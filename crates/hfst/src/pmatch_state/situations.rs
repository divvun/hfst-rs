//! What a match has already tried, for one that would otherwise go round a
//! loop of arcs that read nothing.

use super::*;

/// Everything that settles what a match can still do and what it has written.
/// The parts of any length are numbered, and equal when their numbers are.
// [spec:hfst:sem:pmatch-termination.situation]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Situation {
    net: SymbolNumber,
    state: TransitionTableIndex,
    input_pos: u32,
    tape: u32,
    frame: u32,
    calls: u32,
}

struct Visit {
    weight: Weight,
    /// The frame's `default_symbol_trap` as the visit left it, or `None` while
    /// the match is still in it.
    left: Option<bool>,
}

pub(super) enum Entry {
    Visit(usize),
    /// The match has been there, and left the frame's `default_symbol_trap`
    /// like this.
    Refused(bool),
}

#[derive(Default)]
struct Visits {
    numbers: HashMap<Situation, usize>,
    visits: Vec<Visit>,
}

/// Numbers for lists of words, the same for the same list.
#[derive(Default)]
struct Numbers {
    numbers: HashMap<Vec<u32>, u32>,
    /// The list numbered last, which is most often the next one too.
    last: (Vec<u32>, u32),
}

impl Numbers {
    fn number(&mut self, words: Vec<u32>) -> u32 {
        if words != self.last.0 {
            let next = u32::try_from(self.numbers.len() + 1).expect("value out of u32 range");
            let number = *self.numbers.entry(words.clone()).or_insert(next);
            self.last = (words, number);
        }
        self.last.1
    }
}

#[derive(Default)]
pub(crate) struct Situations {
    frames: Numbers,
    calls: Numbers,
    /// Numbers for tapes, by the number of the tape without its last cell and
    /// what that cell holds.
    tapes: HashMap<(u32, SymbolNumber, SymbolNumber), u32>,
    /// The number of what the tape holds up to each cell, 0 for nothing.
    tape: Vec<u32>,
    seen: Visits,
    /// Whether the match has come round to a situation it was still in.
    pub(super) looped: bool,
}

impl Situations {
    fn tape_number(&self, cells: usize) -> u32 {
        self.tape.get(cells).copied().unwrap_or(0)
    }

    fn frame_number(&mut self, frame: &LocalVariables) -> u32 {
        let mut words = vec![
            frame.context as u32,
            i32::from(frame.tape_step).cast_unsigned(),
            u32::from(frame.negative_context_success),
            u32::from(frame.pending_passthrough),
        ];
        // Outside a context these are left over from the last one, and entering
        // the next one sets them.
        if frame.context != ContextChecking::none {
            words.push(frame.context_placeholder);
            words.push(u32::try_from(frame.max_context_length_remaining).unwrap_or(u32::MAX));
        }
        words.extend(flag_words(&frame.flag_state));
        self.frames.number(words)
    }

    // [spec:hfst:req:pmatch-termination.once]
    fn enter(&mut self, situation: Situation, weight: Weight) -> Entry {
        let visit = Visit { weight, left: None };
        let next = self.seen.visits.len();
        let number = *self.seen.numbers.entry(situation).or_insert(next);
        let Some(known) = self.seen.visits.get_mut(number) else {
            self.seen.visits.push(visit);
            return Entry::Visit(number);
        };
        match known.left {
            None => {
                self.looped = true;
                Entry::Refused(true)
            }
            Some(_) if weight < known.weight => {
                *known = visit;
                Entry::Visit(number)
            }
            Some(default_symbol_trap) => Entry::Refused(default_symbol_trap),
        }
    }
}

fn flag_words(flags: &FdState<SymbolNumber>) -> impl Iterator<Item = u32> {
    flags
        .get_values()
        .iter()
        .map(|value| i32::from(*value).cast_unsigned())
}

impl PmatchContainer {
    #[cold]
    pub(super) fn enter_situation(
        &mut self,
        net: SymbolNumber,
        state: TransitionTableIndex,
        input_pos: u32,
        tape_pos: u32,
        frame: &LocalVariables,
    ) -> Option<Entry> {
        let situations = self.situations.as_mut()?;
        let mut calls = vec![u32::try_from(self.entry_stack.len()).unwrap_or(u32::MAX)];
        calls.extend(&self.entry_stack);
        calls.push(self.stack_depth);
        for stack in &self.rtn_stacks[..self.stack_depth as usize] {
            let call = stack.last().expect("rtn stack at this depth is non-empty");
            let frame = situations.frame_number(&call.caller_frame);
            calls.extend([u32::from(call.caller), call.caller_index, frame]);
        }
        calls.extend(flag_words(&self.global_flag_state));
        for capture in &self.captures {
            calls.extend([capture.begin, capture.end, u32::from(capture.name)]);
        }
        let situation = Situation {
            net,
            state,
            input_pos,
            tape: situations.tape_number(tape_pos as usize),
            frame: situations.frame_number(frame),
            calls: situations.calls.number(calls),
        };
        Some(situations.enter(situation, self.running_weight))
    }

    #[cold]
    pub(super) fn leave_situation(&mut self, visit: usize, default_symbol_trap: bool) {
        if let Some(situations) = &mut self.situations {
            situations.seen.visits[visit].left = Some(default_symbol_trap);
        }
    }

    /// Runs `check`, a negative context, with no situation seen yet, and
    /// forgets those it sees: whether a context matches is written in the frame
    /// it is checked in, which is not the frame of the next check.
    // [spec:hfst:sem:pmatch-termination.context]
    pub(super) fn checking_anew(&mut self, check: impl FnOnce(&mut Self)) {
        let seen = self
            .situations
            .as_mut()
            .map(|situations| std::mem::take(&mut situations.seen));
        check(self);
        if let (Some(situations), Some(seen)) = (&mut self.situations, seen) {
            situations.seen = seen;
        }
    }

    #[inline]
    pub(super) fn write_tape(&mut self, cell: u32, input: SymbolNumber, output: SymbolNumber) {
        self.tape.write_pair(cell, input, output);
        if self.situations.is_some() {
            self.number_tape(cell);
        }
    }

    /// Numbers what the tape holds up to and including `cell`, everything
    /// before it being numbered already.
    #[cold]
    fn number_tape(&mut self, cell: u32) {
        if let Some(situations) = &mut self.situations {
            let cell = cell as usize;
            let written = self.tape.inner[cell];
            let tape = (situations.tape_number(cell), written.input, written.output);
            let next = u32::try_from(situations.tapes.len() + 1).expect("value out of u32 range");
            let number = *situations.tapes.entry(tape).or_insert(next);
            situations
                .tape
                .resize(situations.tape.len().max(cell + 2), 0);
            situations.tape[cell + 1] = number;
        }
    }
}

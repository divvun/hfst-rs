//! Cutting a text into the symbols a match reads.

use icu::normalizer::ComposingNormalizerBorrowed;
use icu::segmenter::GraphemeClusterSegmenter;

use super::*;

/// How many characters outside the alphabet a run remembers from one text to
/// the next. A run may live as long as the program, and the symbol numbers it
/// can give such characters are few.
// [spec:hfst:sem:pmatch-input.outside-alphabet]
const REMEMBERED: usize = 4096;

/// A text, and the stretch of it that each symbol read from it stands for. The
/// stretches lie end to end and cover the text.
// [spec:hfst:req:pmatch-input.lossless]
#[derive(Default)]
pub(crate) struct InputText {
    text: String,
    /// Where the stretch of each input position ends.
    ends: Vec<usize>,
}

impl InputText {
    /// The text the symbol at `position` stands for, empty for the boundary
    /// markers around it.
    pub(super) fn at(&self, position: usize) -> &str {
        let start = match position {
            0 => 0,
            _ => self.ends.get(position - 1).copied().unwrap_or_default(),
        };
        let end = self.ends.get(position).copied().unwrap_or(start);
        &self.text[start..end]
    }
}

impl PmatchContainer {
    // [spec:hfst:def:pmatch.hfst-ol.pmatch-container.initialize-input-fn+1]
    // [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.initialize-input-fn+1]
    // [spec:hfst:sem:pmatch-input.modes]
    // [spec:hfst:req:lookup-run-state.pmatch-shared-core]
    pub fn initialize_input(&mut self, input_s: &str) {
        if self.overlay.symbols.len() > REMEMBERED {
            self.overlay = AlphabetOverlay::default();
            self.unicode_cache.truncate(self.overlay_base() as usize);
        }
        self.input.clear();
        self.text.ends.clear();
        self.text.text.clear();
        self.text.text.push_str(input_s);

        let core = Arc::clone(&self.core);
        let boundary = core.alphabet.get_special(SpecialSymbol::boundary);
        if boundary != NO_SYMBOL_NUMBER {
            self.read_as(boundary, 0);
        }
        let ends: Vec<usize> = GraphemeClusterSegmenter::new()
            .segment_str(input_s)
            .filter(|&end| end != 0)
            .collect();
        let mut start = 0;
        for &end in &ends {
            // Part of a longer symbol already read.
            if end <= start {
                continue;
            }
            let longer = if self.single_codepoint_tokenization {
                None
            } else {
                core.text_symbols(&input_s[start..])
                    .map(|(length, symbol)| (start + length, symbol))
                    .filter(|(stop, _)| *stop > end && ends.binary_search(stop).is_ok())
                    .last()
            };
            match longer {
                Some((stop, symbol)) => {
                    self.read_as(symbol, stop);
                    start = stop;
                }
                None => {
                    self.read_character(&core, &input_s[start..end], start);
                    start = end;
                }
            }
        }
        if boundary != NO_SYMBOL_NUMBER {
            self.read_as(boundary, input_s.len());
        }
    }

    /// Puts `symbol` next on the input, standing for the text up to `end`.
    fn read_as(&mut self, symbol: SymbolNumber, end: usize) {
        self.input.push(symbol);
        self.text.ends.push(end);
    }

    /// Reads one grapheme cluster, which starts at `start` in the text.
    // [spec:hfst:sem:pmatch-input.character+1]
    fn read_character(&mut self, core: &PmatchCore, cluster: &str, start: usize) {
        let end = start + cluster.len();
        let whole = |spelling: &str| {
            core.text_symbols(spelling)
                .find(|&(length, _)| length == spelling.len())
                .map(|(_, symbol)| symbol)
        };
        let composed = ComposingNormalizerBorrowed::new_nfc().normalize(cluster);
        let spellings = if composed.chars().count() < cluster.chars().count() {
            [&*composed, cluster]
        } else {
            [cluster, &*composed]
        };
        if let Some(symbol) = spellings.into_iter().find_map(whole) {
            return self.read_as(symbol, end);
        }
        if cluster == "\r\n" {
            self.read_character(core, "\r", start);
            return self.read_character(core, "\n", start + 1);
        }

        let mut parts = Vec::new();
        let mut at = 0;
        while let Some((length, symbol)) = core.text_symbols(&cluster[at..]).last() {
            at += length;
            parts.push((symbol, start + at));
        }
        match parts.first() {
            Some(_) if at == cluster.len() => {
                for (symbol, stop) in parts {
                    self.read_as(symbol, stop);
                }
            }
            Some(&(symbol, _)) => self.read_as(symbol, end),
            None => {
                let symbol = self.admit(&composed);
                self.read_as(symbol, end);
            }
        }
    }

    /// The number of a character the alphabet has no symbol for, the same one
    /// for as long as the run remembers it.
    // [spec:hfst:sem:pmatch-input.outside-alphabet]
    fn admit(&mut self, character: &str) -> SymbolNumber {
        if let Some(&number) = self.overlay.numbers.get(character) {
            return number;
        }
        let base = self.overlay_base();
        let admitted = self.overlay.symbols.len();
        if admitted >= (NO_SYMBOL_NUMBER - base) as usize {
            // Every number is taken. The text of each position is kept apart
            // from its symbol, so sharing one loses nothing.
            return NO_SYMBOL_NUMBER - 1;
        }
        let number = base + admitted as SymbolNumber;
        let character = Symbol::new(character);
        self.overlay.symbols.push(character.clone());
        self.overlay.numbers.insert(character, number);
        number
    }
}

// A symbol may be as long as its alphabet makes it: a pmatch character list is
// one symbol that names every member, over a thousand bytes in published
// tokenisers. Building, walking and freeing the tries that hold the symbols
// must take no more stack for a long one, since an overflow ends the whole
// program. Each producer runs on a thread whose stack is far smaller than one
// frame for each byte would need.
use hfst::hfst_basic_transducer::HfstBasicTransducer;
use hfst::hfst_basic_transition::HfstBasicTransition;
use hfst::hfst_data_types::Symbol;
use hfst::hfst_tokenizer::HfstTokenizer;
use hfst::hfst_transducer::HfstTransducer;
use hfst::pmatch::PmatchContainer;
use hfst::transducer::{Encoder, SymbolNumber, Transducer, WeightedTables};

const LONG: usize = 1_000_000;

/// What `f` returns on a thread with a 256 KB stack, or why the thread ended.
fn on_a_small_stack<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(f)
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "the thread panicked".to_owned())
}

// [spec:hfst:sem:transducer.hfst-ol.ol-letter-trie.ol-letter-trie-fn+1/test]
// [spec:hfst:sem:transducer.hfst-ol.ol-letter-trie.add-string-fn+1/test]
// [spec:hfst:sem:transducer.hfst-ol.ol-letter-trie.find-key-fn+1/test]
// [spec:hfst:sem:transducer.hfst-ol.ol-letter-trie.has-key-starting-with-fn+1/test]
#[test]
fn an_encoder_takes_a_long_symbol() -> Result<(), String> {
    /// The symbol found at the start of a text, and how many bytes it took.
    type Read = (Option<SymbolNumber>, usize);

    fn step() -> Result<Vec<Read>, String> {
        on_a_small_stack(|| {
            let long = "ab".repeat(LONG / 2);
            let symbols = vec![
                Symbol::new_static("@_EPSILON_SYMBOL_@"),
                Symbol::new_static("a"),
                Symbol::from(long.as_str()),
                Symbol::new_static("bab"),
                Symbol::new_static("b"),
            ];
            let encoder = Encoder::new(&symbols, 5);
            // One byte short of the long symbol, the walk goes all the way down
            // before the first letter turns out to be the longest match.
            [&long, &long[1..], "bb", &long[..LONG - 1], "c"]
                .into_iter()
                .map(|text| {
                    let mut at = 0;
                    (encoder.find_key(text.as_bytes(), &mut at), at)
                })
                .collect()
        })
    }
    fn longest_match_wins(read: Result<Vec<Read>, String>) -> Result<(), String> {
        let read = read?;
        let expected = [
            (Some(2), LONG),
            (Some(3), 3),
            (Some(4), 1),
            (Some(1), 1),
            (None, 1),
        ];
        if read == expected {
            Ok(())
        } else {
            Err(format!("read {read:?}"))
        }
    }
    longest_match_wins(step())
}

// [spec:hfst:sem:transducer.hfst-ol.ol-letter-trie.ol-letter-trie-fn+1/test]
#[test]
fn a_tokeniser_with_a_long_symbol_closes() -> Result<(), String> {
    fn step() -> Result<String, String> {
        on_a_small_stack(|| {
            let mut net = HfstBasicTransducer::new();
            let end = net.add_state_new();
            let long = "å".repeat(LONG / 10);
            for symbol in [long.as_str(), "x"] {
                let symbol = Symbol::from(symbol);
                let arc = HfstBasicTransition::new_symbols(
                    end,
                    symbol.clone(),
                    symbol,
                    0.0,
                    net.coder_mut(),
                );
                net.add_transition(0, &arc, true);
            }
            net.set_final_weight(end, &0.0);
            let top = HfstTransducer::<Transducer<WeightedTables>>::new_from_basic(&net)
                .expect("the network converts");
            let mut run =
                PmatchContainer::new_from_hfst_transducers(vec![top]).expect("the network loads");
            let matched = run.do_match("xåx", 0.0, 0.0);
            drop(run);
            matched
        })
    }
    fn matched_and_closed(matched: Result<String, String>) -> Result<(), String> {
        match matched?.as_str() {
            "xåx" => Ok(()),
            other => Err(format!("matched {other:?}")),
        }
    }
    matched_and_closed(step())
}

// [spec:hfst:sem:hfst-tokenizer.hfst.multi-char-symbol-trie.multi-char-symbol-trie-fn+1/test]
// [spec:hfst:sem:hfst-tokenizer.hfst.multi-char-symbol-trie.add-fn+1/test]
// [spec:hfst:sem:hfst-tokenizer.hfst.multi-char-symbol-trie.add-symbol-rest-fn+1/test]
// [spec:hfst:sem:hfst-tokenizer.hfst.multi-char-symbol-trie.find-fn+1/test]
#[test]
fn a_string_tokenizer_takes_a_long_symbol() -> Result<(), String> {
    fn step() -> Result<Vec<usize>, String> {
        on_a_small_stack(|| {
            // This trie's nodes are 2 KB each, so the symbol is a shorter one.
            let long = "ab".repeat(10_000);
            let mut tokenizer = HfstTokenizer::new();
            tokenizer.add_multichar_symbol(&long);
            tokenizer.add_multichar_symbol("abab");
            tokenizer
                .tokenize_one_level(&format!("{long}abababc"), false)
                .iter()
                .map(|token| token.len())
                .collect()
        })
    }
    fn longest_match_wins(lengths: Result<Vec<usize>, String>) -> Result<(), String> {
        let lengths = lengths?;
        if lengths == [20_000, 4, 1, 1, 1] {
            Ok(())
        } else {
            Err(format!("cut into tokens of {lengths:?} bytes"))
        }
    }
    longest_match_wins(step())
}

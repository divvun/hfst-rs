// What a pmatch run does with the text it is given: which symbol each character
// is read as, and that every byte comes back.
use hfst::hfst_basic_transducer::HfstBasicTransducer;
use hfst::hfst_basic_transition::HfstBasicTransition;
use hfst::hfst_data_types::Symbol;
use hfst::hfst_transducer::HfstTransducer;
use hfst::pmatch::PmatchContainer;
use hfst::pmatch_compiler::PmatchCompiler;
use hfst::pmatch_tokenize::{OutputFormat, TokenizeSettings, match_and_print};
use hfst::transducer::{INFINITE_WEIGHT, Transducer, WeightedTables};
use hfst_openfst::StdVectorFst;

type Weighted = HfstTransducer<Transducer<WeightedTables>>;

/// A run over a network that matches any one of `symbols`, each a symbol of the
/// alphabet exactly as spelled here.
fn one_of(symbols: &[&str]) -> PmatchContainer {
    let mut net = HfstBasicTransducer::new();
    let end = net.add_state_new();
    for symbol in symbols {
        let symbol = Symbol::new(symbol);
        let arc =
            HfstBasicTransition::new_symbols(end, symbol.clone(), symbol, 0.0, net.coder_mut());
        net.add_transition(0, &arc, true);
    }
    net.set_final_weight(end, &0.0);
    let top = Weighted::new_from_basic(&net).expect("the network converts");
    PmatchContainer::new_from_hfst_transducers(vec![top]).expect("the network loads")
}

fn compiled(grammar: &str) -> PmatchContainer {
    let mut compiler = PmatchCompiler::<StdVectorFst>::new();
    let definitions = compiler.compile(grammar).expect("the grammar compiles");
    let nets = definitions
        .iter()
        .map(|(name, net)| {
            let basic = net.to_basic().expect("the definition converts");
            let mut net = Weighted::new_from_basic(&basic).expect("the definition converts");
            net.set_name(name);
            net
        })
        .collect();
    PmatchContainer::new_from_hfst_transducers(nets).expect("the network loads")
}

/// A stretch of text, with what it was matched as, or none if nothing matched
/// it.
type Piece = (String, Option<String>);

/// What a text was cut into, and what it should have been.
struct Cut {
    text: String,
    expected: Vec<Piece>,
    found: Vec<Piece>,
}

fn cut(run: &mut PmatchContainer, text: &str) -> Vec<Piece> {
    run.locate(text, 0.0, INFINITE_WEIGHT)
        .iter()
        .map(|locations| {
            let first = &locations[0];
            let matched = (first.output != "@_NONMATCHING_@").then(|| first.output.clone());
            (first.input.clone(), matched)
        })
        .collect()
}

/// `text` read by a run that matches any one of `symbols`.
fn cut_by(symbols: &[&str], multichar: bool, text: &str, expected: &[(&str, &str)]) -> Cut {
    let mut run = one_of(symbols);
    run.set_single_codepoint_tokenization(!multichar);
    Cut {
        text: text.to_owned(),
        expected: expected
            .iter()
            .map(|&(input, matched)| {
                let matched = (!matched.is_empty()).then(|| matched.to_owned());
                (input.to_owned(), matched)
            })
            .collect(),
        found: cut(&mut run, text),
    }
}

fn cut_as_expected(cuts: Vec<Cut>) -> Result<(), String> {
    for Cut {
        text,
        expected,
        found,
    } in cuts
    {
        if found != expected {
            return Err(format!(
                "{} was cut into {found:?}, not {expected:?}",
                text.escape_unicode()
            ));
        }
    }
    Ok(())
}

struct Trip {
    given: String,
    back: String,
}

fn came_back(trips: Vec<Trip>) -> Result<(), String> {
    for Trip { given, back } in trips {
        if given != back {
            return Err(format!(
                "{} came back as {}",
                given.escape_unicode(),
                back.escape_unicode()
            ));
        }
    }
    Ok(())
}

// [spec:hfst:sem:pmatch-input.character+1/test]
// [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.initialize-input-fn+1/test]
#[test]
fn a_character_is_read_whole_however_encoded() -> Result<(), String> {
    fn step() -> Vec<Cut> {
        const CASES: [(&[&str], &str, &str); 15] = [
            (&["é"], "é", "é"),
            (&["é"], "e\u{301}", "é"),
            (&["e", "é"], "e\u{301}", "é"),
            (&["e\u{301}", "é"], "e\u{301}", "é"),
            (&["e\u{301}", "é"], "é", "é"),
            (&["\u{387}", "\u{b7}"], "\u{387}", "\u{387}"),
            (&["e\u{301}"], "é", "e\u{301}"),
            (&["а\u{304}", "а"], "а\u{304}", "а\u{304}"),
            (&["\u{1ed}"], "\u{1eb}\u{304}", "\u{1ed}"),
            (&["\u{1ed}"], "o\u{304}\u{328}", "\u{1ed}"),
            (&["한"], "\u{1112}\u{1161}\u{11ab}", "한"),
            (
                &["\u{1112}\u{1161}\u{11ab}"],
                "한",
                "\u{1112}\u{1161}\u{11ab}",
            ),
            (&["☺\u{fe0f}", "☺"], "☺\u{fe0f}", "☺\u{fe0f}"),
            (
                &["👨\u{200d}👩\u{200d}👧"],
                "👨\u{200d}👩\u{200d}👧",
                "👨\u{200d}👩\u{200d}👧",
            ),
            (&["🇳🇴"], "🇳🇴", "🇳🇴"),
        ];
        [false, true]
            .into_iter()
            .flat_map(|multichar| {
                CASES.map(|(symbols, text, matched)| {
                    cut_by(symbols, multichar, text, &[(text, matched)])
                })
            })
            .collect()
    }
    cut_as_expected(step())
}

// [spec:hfst:sem:pmatch-input.character+1/test]
// [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.initialize-input-fn+1/test]
#[test]
fn a_character_is_read_as_its_parts() -> Result<(), String> {
    fn step() -> Vec<Cut> {
        [false, true]
            .into_iter()
            .flat_map(|multichar| {
                let parts = |symbols: &[&str]| {
                    let text = symbols.concat();
                    let each: Vec<(&str, &str)> = symbols.iter().map(|s| (*s, *s)).collect();
                    cut_by(symbols, multichar, &text, &each)
                };
                [
                    parts(&["o", "\u{304}", "\u{328}"]),
                    parts(&["🇳", "🇴"]),
                    parts(&["👍", "🏽"]),
                    parts(&["\u{1112}", "\u{1161}"]),
                    parts(&["\r", "\n"]),
                    cut_by(&["\n"], multichar, "\r\n", &[("\r", ""), ("\n", "\n")]),
                ]
            })
            .collect()
    }
    cut_as_expected(step())
}

// [spec:hfst:sem:pmatch-input.character+1/test]
// [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.initialize-input-fn+1/test]
#[test]
fn unknown_marks_stay_with_their_base() -> Result<(), String> {
    fn step() -> Vec<Cut> {
        [false, true]
            .into_iter()
            .flat_map(|multichar| {
                let base = |symbols: &[&str], text: &str| {
                    cut_by(symbols, multichar, text, &[(text, symbols[0])])
                };
                [
                    base(&["x"], "x\u{300}\u{301}"),
                    base(&["а\u{304}", "а"], "а\u{304}\u{301}"),
                    base(&["☺"], "☺\u{fe0f}"),
                    base(&["5"], "5\u{fe0f}\u{20e3}"),
                    base(&["👍"], "👍🏽"),
                    base(&["👨", "👩"], "👨\u{200d}👩\u{200d}👧"),
                    // With no symbol at its start, a character is unknown.
                    cut_by(
                        &["x"],
                        multichar,
                        "❤\u{fe0f}x",
                        &[("❤\u{fe0f}", ""), ("x", "x")],
                    ),
                    cut_by(
                        &["x"],
                        multichar,
                        "\u{300}x",
                        &[("\u{300}", ""), ("x", "x")],
                    ),
                ]
            })
            .collect()
    }
    cut_as_expected(step())
}

// [spec:hfst:sem:pmatch-input.character+1/test]
#[test]
fn an_unknown_word_is_matched_however_encoded() -> Result<(), String> {
    fn step() -> Vec<Cut> {
        // A lexicon that takes both spellings, and any other word of letters
        // listed composed.
        let mut run = compiled(
            "Define lexicon [{é} | {e\u{301}}] {a} ;\n\
             Define TOP [lexicon | Lst({aéx})+] LC(Whitespace | #) RC(Whitespace | #) EndTag(w) ;\n",
        );
        run.set_single_codepoint_tokenization(true);
        ["éa xéa", "e\u{301}a xe\u{301}a"]
            .map(|text| {
                let words: Vec<&str> = text.split(' ').collect();
                Cut {
                    text: text.to_owned(),
                    expected: vec![
                        (words[0].to_owned(), Some("éa".to_owned())),
                        (" ".to_owned(), None),
                        (words[1].to_owned(), Some("xéa".to_owned())),
                    ],
                    found: cut(&mut run, text),
                }
            })
            .into()
    }
    cut_as_expected(step())
}

// [spec:hfst:sem:pmatch-input.modes/test]
#[test]
fn long_symbols_end_where_characters_do() -> Result<(), String> {
    fn step() -> Vec<Cut> {
        let symbols = ["n", "New York", "ch", "c", "h", "o"];
        vec![
            cut_by(&symbols, true, "New York", &[("New York", "New York")]),
            cut_by(
                &symbols,
                true,
                "ch\u{301}ch",
                &[("c", "c"), ("h\u{301}", "h"), ("ch", "ch")],
            ),
            cut_by(
                &symbols,
                false,
                "cho",
                &[("c", "c"), ("h", "h"), ("o", "o")],
            ),
        ]
    }
    cut_as_expected(step())
}

// [spec:hfst:sem:pmatch-input.symbols/test]
#[test]
fn text_spelling_a_network_symbol_is_text() -> Result<(), String> {
    fn step() -> Vec<Cut> {
        let mut run = compiled("Define TOP [{cat} | Lst({ab})] LC(Whitespace | #) EndTag(w) ;\n");
        let mut cuts = Vec::new();
        for multichar in [false, true] {
            run.set_single_codepoint_tokenization(!multichar);
            for spelling in [
                "@BOUNDARY@",
                "@_EPSILON_SYMBOL_@",
                "@_IDENTITY_SYMBOL_@",
                "@PMATCH_ENTRY@",
                "@PMATCH_LC_EXIT@",
                "@PMATCH_ENDTAG_w@",
                "@L.a_b_@",
            ] {
                let text = format!("cat {spelling} cat");
                let cat = ("cat".to_owned(), Some("cat".to_owned()));
                cuts.push(Cut {
                    expected: vec![cat.clone(), (format!(" {spelling} "), None), cat],
                    found: cut(&mut run, &text),
                    text,
                });
            }
        }
        cuts
    }
    cut_as_expected(step())
}

// [spec:hfst:sem:pmatch-input.copied-text/test]
// [spec:hfst:sem:pmatch.hfst-ol.pmatch-alphabet.locatefy-fn+1/test]
#[test]
fn a_form_is_spelled_as_the_text() -> Result<(), String> {
    /// How a location spells `é+N`, matched in a text that writes it decomposed.
    struct Spelled {
        input: String,
        symbols: Vec<String>,
        matched: String,
        output: String,
    }

    fn form_is_the_texts_and_lemma_the_lexicons(
        Spelled {
            input,
            symbols,
            matched,
            output,
        }: Spelled,
    ) -> Result<(), String> {
        let text = "e\u{301}";
        if input == text && symbols == [text] && matched == "é" && output == "é+N" {
            Ok(())
        } else {
            Err(format!(
                "{input:?} of {symbols:?}, matched as {matched:?}, gave {output:?}"
            ))
        }
    }

    fn step() -> Spelled {
        let mut run = compiled("Define TOP {é}:{é+N} EndTag(w) ;\n");
        let found = run.locate("e\u{301}", 0.0, INFINITE_WEIGHT);
        let first = &found[0][0];
        Spelled {
            input: first.input.clone(),
            symbols: first
                .input_symbol_strings
                .iter()
                .map(Symbol::to_string)
                .collect(),
            matched: first.matched.clone(),
            output: first.output.clone(),
        }
    }
    form_is_the_texts_and_lemma_the_lexicons(step())
}

// [spec:hfst:sem:pmatch-input.copied-text/test]
// [spec:hfst:sem:pmatch.hfst-ol.pmatch-alphabet.stringify-fn+1/test]
#[test]
fn unchanged_text_is_printed_as_given() -> Result<(), String> {
    fn step() -> Vec<Trip> {
        let mut tagging = compiled("Define TOP {é} EndTag(w) ;\n");
        let mut rewriting = compiled("Define TOP [?:x Lst({ab}):{y}] EndTag(w) ;\n");
        vec![
            Trip {
                given: "x <w>e\u{301}</w> x".to_owned(),
                back: tagging.do_match("x e\u{301} x", 0.0, 0.0),
            },
            // The unknown symbol and a list, read but not copied, still stand
            // for the characters they were.
            Trip {
                given: "ø\u{301}b".to_owned(),
                back: rewriting.locate("ø\u{301}b", 0.0, INFINITE_WEIGHT)[0][0]
                    .input
                    .clone(),
            },
        ]
    }
    came_back(step())
}

fn lemma_is_quoted(printed: String) -> Result<(), String> {
    if printed == "\"<e\u{301}>\"\n\t\"é\"+N\n\n" {
        Ok(())
    } else {
        Err(format!("printed {printed:?}"))
    }
}

// [spec:hfst:sem:pmatch-tokenize.hfst-ol-tokenize.print-location-vector-fn+1/test]
#[test]
fn a_cg_lemma_is_quoted_in_any_spelling() -> Result<(), String> {
    fn step() -> String {
        let mut run = compiled("Define TOP {é}:{é+N} EndTag(w) ;\n");
        let settings = TokenizeSettings {
            output_format: OutputFormat::cg,
            ..TokenizeSettings::default()
        };
        let mut printed = Vec::new();
        match_and_print(&mut run, &mut printed, "e\u{301}", &settings);
        String::from_utf8_lossy(&printed).into_owned()
    }
    lemma_is_quoted(step())
}

// [spec:hfst:sem:pmatch-input.outside-alphabet/test]
#[test]
fn more_characters_than_symbol_numbers_come_back() -> Result<(), String> {
    fn step() -> Vec<Trip> {
        // The scalar values from `first` on, more than a symbol number counts.
        fn scalars(first: u32) -> Vec<char> {
            (first..=0x10ffff)
                .filter_map(char::from_u32)
                .take(66_000)
                .collect()
        }
        let mut run = one_of(&["x"]);
        run.set_single_codepoint_tokenization(true);
        // All in one text, then a few at a time over a run's life.
        let mut texts: Vec<String> = vec![scalars(0x20000).iter().collect()];
        texts.extend(
            scalars(0x3400)
                .chunks(1_000)
                .map(|some| some.iter().collect()),
        );
        texts
            .into_iter()
            .map(|given| Trip {
                back: run.do_match(&given, 0.0, 0.0),
                given,
            })
            .collect()
    }
    came_back(step())
}

/// Repeatable pseudo-random numbers: xorshift64*.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % limit
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    fn scalar(&mut self) -> char {
        loop {
            let limit = [0x80, 0x800, 0x10000, 0x110000][self.below(4)];
            if let Some(c) = char::from_u32(self.below(limit) as u32) {
                return c;
            }
        }
    }

    /// Text that puts together what clusters are made of, words and characters
    /// the grammars know, spellings of their own symbols, and anything else.
    fn text(&mut self) -> String {
        const PIECES: [&str; 44] = [
            "cat",
            "dog",
            "a",
            "b",
            "é",
            "e\u{301}",
            "e",
            "ŋ",
            "ма\u{304}",
            "а",
            "\u{304}",
            "\u{301}",
            "\u{300}",
            "\u{323}",
            "\u{328}",
            "\u{34f}",
            "\u{fe0f}",
            "\u{fe0e}",
            "\u{200d}",
            "\u{200c}",
            "\u{20e3}",
            "5",
            "☺",
            "❤",
            "👍",
            "🏽",
            "👨",
            "👩",
            "🇳",
            "🇴",
            "\u{1112}",
            "\u{1161}",
            "\u{11ab}",
            "한",
            "क",
            "\u{94d}",
            "\u{93f}",
            " ",
            "\n",
            "\r",
            "\r\n",
            "\0",
            "\\",
            "\u{ad}",
        ];
        const SPELLINGS: [&str; 6] = [
            "@BOUNDARY@",
            "@_EPSILON_SYMBOL_@",
            "@PMATCH_ENTRY@",
            "@L.a_b_@",
            "New York",
            "@",
        ];
        let mut text = String::new();
        for _ in 0..self.below(24) {
            match self.below(12) {
                0 => text.push_str(self.pick(&SPELLINGS)),
                1 | 2 => text.push(self.scalar()),
                _ => text.push_str(self.pick(&PIECES)),
            }
        }
        text
    }
}

/// Networks that between them reach every arc that reads a character: words,
/// lists, exclusive lists, the unknown symbol, contexts and captures.
const GRAMMARS: [&str; 5] = [
    "Define TOP [{cat} | {dog}] EndTag(animal) ;\n",
    "Define TOP [{cat}:{cat+N} | {ма\u{304}} | {☺}] LC(Whitespace | #) RC(Whitespace | #) EndTag(w) ;\n",
    "Define TOP [Lst({abé5}) | Lst({\u{304}}) | {ŋ}]+ EndTag(w) ;\n",
    "Define TOP Exc({ \n})+ EndTag(w) ;\n",
    "Define TOP {a} ?:{b} EndTag(w) | [{New York}] EndTag(place) | {c} ?* {t} EndTag(w) ;\n",
];

// [spec:hfst:req:pmatch-input.lossless/test]
#[test]
fn any_text_comes_back_in_either_mode() -> Result<(), String> {
    fn step() -> Vec<Trip> {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        let mut trips = Vec::new();
        for grammar in GRAMMARS {
            let mut run = compiled(grammar);
            for round in 0..200 {
                let given = random.text();
                run.set_single_codepoint_tokenization(round % 2 == 0);
                let located = run.locate(&given, 0.0, INFINITE_WEIGHT);
                trips.push(Trip {
                    given: given.clone(),
                    back: located.iter().map(|l| l[0].input.as_str()).collect(),
                });
                let rewrites = grammar.contains(':');
                if !rewrites {
                    run.set_mark_patterns(false);
                    trips.push(Trip {
                        back: run.do_match(&given, 0.0, 0.0),
                        given,
                    });
                }
            }
        }
        trips
    }
    came_back(step())
}

// [spec:hfst:req:pmatch-input.any-stack/test]
// [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.try-recurse-fn+2/test]
#[test]
fn a_long_word_fits_any_stack() -> Result<(), String> {
    fn step() -> Vec<Trip> {
        let core = compiled("Define TOP Lst({ab})+ EndTag(w) ;\n").core();
        // Within the recursion the archive allows, and past it.
        [4_000, 6_000]
            .into_iter()
            .map(|length| {
                let given = "ab".repeat(length / 2);
                let core = core.clone();
                let text = given.clone();
                let matched = std::thread::Builder::new()
                    .stack_size(2 * 1024 * 1024)
                    .spawn(move || {
                        PmatchContainer::from_core(core)
                            .locate(&text, 0.0, INFINITE_WEIGHT)
                            .iter()
                            .map(|l| l[0].input.as_str())
                            .collect()
                    })
                    .map(|thread| thread.join());
                Trip {
                    given,
                    back: match matched {
                        Ok(Ok(back)) => back,
                        _ => "the thread did not end by itself".to_owned(),
                    },
                }
            })
            .collect()
    }
    came_back(step())
}

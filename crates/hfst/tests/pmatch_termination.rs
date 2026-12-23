// A pmatch network that can go round without reading anything still ends, with
// the readings it has.
//
// Each run is on a thread of its own, given longer than any of them needs: a
// match that does not end is left behind and reported.
use std::sync::mpsc;
use std::time::Duration;

use hfst::hfst_transducer::HfstTransducer;
use hfst::pmatch::PmatchContainer;
use hfst::pmatch_compiler::PmatchCompiler;
use hfst::transducer::{INFINITE_WEIGHT, Transducer, Weight, WeightedTables};
use hfst_openfst::StdVectorFst;

/// Hundreds of times what any of these matches takes.
const LIMIT: Duration = Duration::from_secs(2);

/// A loop that has a way through it for every order of its flags, at a state
/// that also reads, as the published Finnish tokeniser had.
const FLAGS: &str = "set need-separators off\n\
    Define flag \"@P.One.ON@\" | \"@P.Two.ON@\" | \"@U.Three.ON@\" | \"@P.Four.ON@\" ;\n\
    Define letter Lst({aäbdefghijklmnoprstuvyö}) ;\n";

fn compiled(grammar: &str) -> PmatchContainer {
    let mut compiler = PmatchCompiler::<StdVectorFst>::new();
    let definitions = compiler.compile(grammar).expect("the grammar compiles");
    let nets = definitions
        .iter()
        .map(|(name, net)| {
            let basic = net.to_basic().expect("the definition converts");
            let mut net = HfstTransducer::<Transducer<WeightedTables>>::new_from_basic(&basic)
                .expect("the definition converts");
            net.set_name(name);
            net
        })
        .collect();
    PmatchContainer::new_from_hfst_transducers(nets).expect("the network loads")
}

type Token = (String, Vec<Weight>);

/// The tokens a network found in a text, or `None` if it did not end, and those
/// it should have found.
struct Match {
    grammar: String,
    text: String,
    expected: Vec<Token>,
    found: Option<Vec<Token>>,
}

fn matched(definitions: &str, text: &str, expected: &[(&str, &[Weight])]) -> Match {
    let (sender, receiver) = mpsc::channel();
    let grammar = format!("{FLAGS}{definitions}\n");
    let mut run = compiled(&grammar);
    let given = text.to_owned();
    std::thread::spawn(move || {
        let found: Vec<Token> = run
            .locate(&given, 0.0, INFINITE_WEIGHT)
            .iter()
            .filter(|token| token[0].output != "@_NONMATCHING_@")
            .map(|token| {
                let weights = token.iter().map(|reading| reading.weight).collect();
                (token[0].input.clone(), weights)
            })
            .collect();
        // Nobody is listening once the time is up.
        let _ = sender.send(found);
    });
    Match {
        grammar,
        text: text.to_owned(),
        expected: expected
            .iter()
            .map(|&(input, weights)| (input.to_owned(), weights.to_vec()))
            .collect(),
        found: receiver.recv_timeout(LIMIT).ok(),
    }
}

fn found_as_expected(matches: Vec<Match>) -> Result<(), String> {
    for Match {
        grammar,
        text,
        expected,
        found,
    } in matches
    {
        let Some(found) = found else {
            return Err(format!(
                "{text:?} was not matched in {LIMIT:?} by\n{grammar}"
            ));
        };
        if found != expected {
            return Err(format!(
                "in {text:?} was found {found:?}, not {expected:?}, by\n{grammar}"
            ));
        }
    }
    Ok(())
}

// [spec:hfst:req:pmatch-termination.once/test]
// [spec:hfst:sem:pmatch-termination.situation/test]
#[test]
fn a_loop_of_flags_ends() -> Result<(), String> {
    fn step() -> Vec<Match> {
        const LONG: &str = "epäjärjestelmällistyttämättömyydellänsäkäänköhän";
        let word = "Define word flag* letter [letter | flag]* ;\n";
        let in_context =
            "Define TOP word LC([Whitespace | #]) RC([Whitespace | {.} | #]) EndTag(w) ;";
        vec![
            matched(
                &format!("{word}{in_context}"),
                "talo on kaunis.",
                &[("talo", &[0.0]), ("on", &[0.0]), ("kaunis", &[0.0])],
            ),
            matched(&format!("{word}{in_context}"), LONG, &[(LONG, &[0.0])]),
            matched(
                &format!("{word}Define TOP {{x}} Ins(word) {{x}} EndTag(w) ;"),
                "talo xtalox",
                &[("xtalox", &[0.0])],
            ),
            matched(
                "Define TOP letter+ RC([flag | letter]* {x}) EndTag(w) ;",
                "talox on",
                &[("talo", &[0.0])],
            ),
            matched(
                "Define TOP LC({x} [flag | letter]*) letter EndTag(w) ;",
                "oxon",
                &[("o", &[0.0]), ("n", &[0.0])],
            ),
        ]
    }
    found_as_expected(step())
}

// [spec:hfst:req:pmatch-termination.once/test]
#[test]
fn a_loop_is_left_by_its_cheapest_way() -> Result<(), String> {
    fn step() -> Vec<Match> {
        // Whichever of the two ways to one situation is tried first.
        let dear = "\"@P.One.ON@\"::3";
        let cheap_before = "\"@P.One.AB@\" \"@P.One.ON@\"::1";
        let cheap_after = "\"@P.One.YZ@\" \"@P.One.ON@\"::1";
        [cheap_before, cheap_after]
            .into_iter()
            .map(|cheap| {
                matched(
                    &format!(
                        "Define TOP [{dear} | {cheap} | \"@P.Two.ON@\"]* {{a}} \"@R.One.ON@\" EndTag(w) ;"
                    ),
                    "a",
                    &[("a", &[1.0])],
                )
            })
            .collect()
    }
    found_as_expected(step())
}

// [spec:hfst:sem:pmatch-termination.context/test]
#[test]
fn a_negative_context_is_checked_each_time() -> Result<(), String> {
    fn step() -> Vec<Match> {
        vec![
            // Two states with one context after them, come to in one situation.
            matched(
                "Define TOP {a} [\"@P.One.OFF@\" | \"@P.One.ON@\" \"@P.One.OFF@\" ({b})] \
                 NRC(flag* {x}) EndTag(w) ;",
                "ax",
                &[],
            ),
            matched(
                "Define TOP flag* {a} NRC(flag* {x}) EndTag(w) ;",
                "ax an",
                &[("a", &[0.0])],
            ),
            matched(
                "Define TOP NLC({x} flag*) {a} EndTag(w) ;",
                "xa na",
                &[("a", &[0.0])],
            ),
        ]
    }
    found_as_expected(step())
}

// [spec:hfst:sem:pmatch-termination.unchanged/test]
#[test]
fn without_a_loop_every_way_is_given() -> Result<(), String> {
    fn step() -> Vec<Match> {
        vec![matched(
            "Define TOP {a} [0:0 | \"@P.One.ON@\" | \"@P.Two.ON@\"] {b} EndTag(w) ;",
            "ab",
            &[("ab", &[0.0, 0.0, 0.0])],
        )]
    }
    found_as_expected(step())
}

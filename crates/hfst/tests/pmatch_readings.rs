// How an analysis is printed as a CG-3 reading.
use hfst::hfst_data_types::Symbol;
use hfst::pmatch_tokenize::{TokenizeSettings, print_cg_subreading, print_cg_subreading_ex};

/// An analysis' symbols, and the reading they should be printed as.
const CASES: [(&[&str], &str); 8] = [
    (&["k", "î", " V", " TA"], "\"kî\" V TA"),
    (
        &["PV/e ", "PV/wi ", "k", "î", " V", " TA"],
        "\"kî\" PV/e PV/wi V TA",
    ),
    (
        &[" Use/Circ", "2", "2", " A", " Arab"],
        "\"22\" Use/Circ A Arab",
    ),
    (
        &["@PMATCH_BACKTRACK@", "TA ", "u", " Pron"],
        "\"u\" TA Pron",
    ),
    (&["PV/e ", "k", "î"], "\"kî\" PV/e"),
    (
        &["PV/e ", "k", "î", " V", "k", " N"],
        "\"kî\" PV/e V\"k\" N",
    ),
    (&["PV/e ", "\\", " V"], "\"\\\\\" PV/e V"),
    (&[" Ipc", " Phr"], " Ipc Phr"),
];

// [spec:hfst:sem:pmatch-tokenize.hfst-ol-tokenize.print-cg-subreading-fn+1/test]
// [spec:hfst:sem:pmatch-tokenize.hfst-ol-tokenize.print-cg-subreading-ex-fn+1/test]
#[test]
fn a_reading_opens_with_its_lemma() -> Result<(), String> {
    struct Printed {
        expected: String,
        plain: String,
        extended: String,
    }

    fn lemma_comes_first(printed: Vec<Printed>) -> Result<(), String> {
        for Printed {
            expected,
            plain,
            extended,
        } in printed
        {
            if plain != expected || extended != expected {
                return Err(format!(
                    "expected {expected:?}, got {plain:?} and {extended:?}"
                ));
            }
        }
        Ok(())
    }

    fn step() -> Vec<Printed> {
        let settings = TokenizeSettings {
            print_weights: true,
            ..TokenizeSettings::default()
        };
        let text = |printed| String::from_utf8(printed).expect("a reading is UTF-8");
        CASES
            .iter()
            .map(|(symbols, expected)| {
                let symbols: Vec<Symbol> = symbols.iter().copied().map(Symbol::new).collect();
                let form = [Symbol::new("x")];
                let (mut plain, mut extended) = (Vec::new(), Vec::new());
                print_cg_subreading(
                    2,
                    0,
                    symbols.len(),
                    &symbols,
                    0.0,
                    0,
                    1,
                    &form,
                    &mut plain,
                    &settings,
                );
                print_cg_subreading_ex(
                    2,
                    0,
                    symbols.len(),
                    &symbols,
                    0.0,
                    0,
                    1,
                    &form,
                    "",
                    &mut extended,
                    &settings,
                );
                Printed {
                    expected: format!("\t\t{expected} <W:0.0> \"<x>\"\n"),
                    plain: text(plain),
                    extended: text(extended),
                }
            })
            .collect()
    }
    lemma_comes_first(step())
}

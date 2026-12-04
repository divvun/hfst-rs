// Behavioral coverage for the PMATCH compiler and its PmatchObject AST /
// global-definition-table model. pmatch_compiler.rs is otherwise untested
// (only examples/pmatch_smoke.rs and pmatch_container_smoke.rs exercise it);
// these tests lock the compile + match + definition-reference (DAG) paths
// across the major node types so the static-mut / raw-pointer -> safe
// conversion (idiom1.pmatch) is validated rather than blind. The grammar
// constructs (predefined acceptors, repetition, references, EndTag) mirror
// scripts/windows_tests/test.pmatch.
use hfst::hfst_transducer::HfstTransducer;
use hfst::pmatch::PmatchContainer;
use hfst::pmatch_compiler::PmatchCompiler;
use hfst::transducer::{Transducer, WeightedTables};
use hfst_openfst::StdVectorFst;

// States of the named definition produced by compiling `src`.
fn def_states(src: &str, name: &str) -> Result<u32, hfst::error::Error> {
    let mut c = PmatchCompiler::<StdVectorFst>::new();
    let defs = c.compile(src)?;
    let d = defs
        .get(name)
        .unwrap_or_else(|| panic!("no {name} in pmatch result"));
    Ok(d.number_of_states())
}

fn top_states(src: &str) -> Result<u32, hfst::error::Error> {
    def_states(src, "TOP")
}

// Compile `src` to TOP, build a runtime container, and return the match output.
fn compile_and_match(src: &str, input: &str) -> Result<String, hfst::error::Error> {
    let mut compiler = PmatchCompiler::<StdVectorFst>::new();
    let defs = compiler.compile(src)?;
    let top = defs.get("TOP").expect("no TOP in pmatch result");
    // The pmatch runtime pins the weighted optimized-lookup backend; convert the
    // compiled tropical TOP through the basic transducer (the typed replacement
    // for the old runtime convert()).
    let top_owned = HfstTransducer::<Transducer<WeightedTables>>::new_from_basic(&top.to_basic()?)?;
    let mut container = PmatchContainer::new_from_hfst_transducers(vec![top_owned])?;
    Ok(container.do_match(input, 0.0, 0.0))
}

#[test]
fn compile_simple_union() -> Result<(), hfst::error::Error> {
    assert!(top_states("Define TOP [{cat} | {dog}] ;\n")? >= 1);
    Ok(())
}

#[test]
fn compile_concatenation() -> Result<(), hfst::error::Error> {
    // juxtaposition concatenates.
    assert!(top_states("Define TOP {ab} {cd} ;\n")? >= 1);
    Ok(())
}

#[test]
fn compile_optional_and_union() -> Result<(), hfst::error::Error> {
    assert!(top_states("Define TOP [{a} | {b}] ({c}) ;\n")? >= 1);
    Ok(())
}

#[test]
fn compile_predefined_acceptors_and_repetition() -> Result<(), hfst::error::Error> {
    // UppercaseAlpha / Alpha predefined sets with * and +, behind a reference.
    let src = "Define CapWord UppercaseAlpha Alpha* ;\nDefine TOP CapWord+ EndTag(word) ;\n";
    assert!(top_states(src)? >= 1);
    Ok(())
}

#[test]
fn compile_definition_reference() -> Result<(), hfst::error::Error> {
    // A definition referenced by name from TOP exercises the DEFINITIONS table
    // and AST cross-references (the DAG path the conversion touches).
    let src = "Define Animal [{cat} | {dog}] ;\nDefine TOP Animal ;\n";
    assert!(top_states(src)? >= 1);
    Ok(())
}

#[test]
fn compile_deep_dag_french_streets() -> Result<(), hfst::error::Error> {
    // The test.pmatch grammar: a multi-level DAG (TOP -> StreetFr -> StreetWordFr
    // / DeFr / CapWord), predefined acceptors, repetition, optional, EndTag.
    let src = "\
Define CapWord UppercaseAlpha Alpha* ;
Define StreetWordFr [{avenue} | {boulevard} | {rue}] ;
Define DeFr [ [{de} | {du} | {des}] Whitespace ] | [{d'} | {l'}] ;
Define StreetFr StreetWordFr (Whitespace DeFr) CapWord+ ;
Define TOP StreetFr EndTag(PseudoFrenchStreetName) ;
";
    assert!(top_states(src)? >= 1);
    Ok(())
}

#[test]
fn match_endtag_runtime() -> Result<(), hfst::error::Error> {
    let out = compile_and_match("Define TOP [{cat} | {dog}] EndTag(animal) ;\n", "cat")?;
    assert!(
        out.contains("cat"),
        "expected 'cat' in match output, got {out:?}"
    );
    let out2 = compile_and_match("Define TOP [{cat} | {dog}] EndTag(animal) ;\n", "dog")?;
    assert!(
        out2.contains("dog"),
        "expected 'dog' in match output, got {out2:?}"
    );
    Ok(())
}

#[test]
fn match_numerals_runtime() -> Result<(), hfst::error::Error> {
    // Numeral+ predefined acceptor with a tag, matched against digits.
    let out = compile_and_match("Define TOP Numeral+ EndTag(num) ;\n", "123")?;
    assert!(
        out.contains("123"),
        "expected '123' in match output, got {out:?}"
    );
    Ok(())
}

// Regression: the giellacg (--giella-cg) input driver 'process_input_0delim'
// accumulated raw input bytes into a Rust String via `ch as char`, which
// reinterprets each UTF-8 byte as a Latin-1 codepoint and corrupts multibyte
// characters BEFORE they reach the matcher. A known word containing 'å'
// (0xC3 0xA5) then failed to match and was split at the byte boundary
// ("<g>" ... "<etie>"). Drive the driver with a NUL-delimited multibyte input
// and assert the word tokenizes whole.
#[test]
fn giellacg_input_preserves_multibyte_utf8() -> Result<(), hfst::error::Error> {
    use hfst::pmatch_tokenize::{OutputFormat, TokenizeSettings, process_input_0delim};

    let mut compiler = PmatchCompiler::<StdVectorFst>::new();
    let defs = compiler.compile("Define TOP {gåetie} EndTag(N) ;\n")?;
    let top = defs.get("TOP").expect("no TOP in pmatch result");
    let top_owned = HfstTransducer::<Transducer<WeightedTables>>::new_from_basic(&top.to_basic()?)?;
    let mut container = PmatchContainer::new_from_hfst_transducers(vec![top_owned])?;
    container.set_single_codepoint_tokenization(true);

    let settings = TokenizeSettings {
        output_format: OutputFormat::giellacg,
        print_all: true,
        print_weights: true,
        ..TokenizeSettings::default()
    };

    // "gåetie\0" — å is the two bytes 0xC3 0xA5.
    let input: &[u8] = b"g\xc3\xa5etie\0";
    let mut reader = input;
    let mut out: Vec<u8> = Vec::new();
    process_input_0delim(
        &mut container,
        &mut reader,
        &mut out,
        false,
        &settings,
        false,
    );
    let out = String::from_utf8_lossy(&out);

    assert!(
        out.contains("gåetie"),
        "multibyte word should tokenize whole, got:\n{out}"
    );
    assert!(
        !out.contains("\"<g>\""),
        "word was split at the multibyte boundary:\n{out}"
    );
    Ok(())
}

// [spec:hfst:sem:pmatch-tokenize.hfst-ol-tokenize.print-splitlocs-r-fn+1/test]
#[test]
fn giellacg_backtracking_nests_subreadings_from_each_location() {
    use hfst::pmatch::Location;
    use hfst::pmatch_tokenize::{TokenizeSettings, print_splitlocs_r};

    let symbols = |lemma: &str, tag: &str| {
        lemma
            .chars()
            .map(|c| c.to_string().into())
            .chain(std::iter::once(tag.into()))
            .collect::<Vec<_>>()
    };
    let adjective = Location {
        output: "oktasaš A".into(),
        input_symbol_strings: vec!["oktasaš".into()],
        output_symbol_strings: symbols("oktasaš", " A"),
        ..Location::default()
    };
    let mut noun_and_clitic = symbols("doaibma", " N");
    let clitic_start = noun_and_clitic.len();
    noun_and_clitic.extend(symbols("ge", " Pcle"));
    let noun_with_clitic = Location {
        output: "doaibma N ge Pcle".into(),
        input_symbol_strings: vec![" doaimmaid".into(), "ge".into()],
        output_symbol_strings: noun_and_clitic,
        input_parts: vec![1],
        output_parts: vec![clitic_start],
        ..Location::default()
    };
    let unsplit_noun = Location {
        output: "doaibma N".into(),
        input_symbol_strings: vec![" doaimmaidge".into()],
        output_symbol_strings: symbols("doaibma", " N"),
        ..Location::default()
    };
    let splitlocs = vec![vec![adjective], vec![noun_with_clitic, unsplit_noun]];
    let mut output = Vec::new();
    let mut buffers = vec![Vec::new(); splitlocs.len()];

    print_splitlocs_r(
        &mut output,
        &splitlocs,
        splitlocs.len() - 1,
        0,
        1,
        &mut buffers,
        &TokenizeSettings::default(),
    );

    assert_eq!(
        String::from_utf8(output).unwrap(),
        concat!(
            "\t\"ge\" Pcle \"<ge>\"\n",
            "\t\t\"doaibma\" N \"< doaimmaid>\"\n",
            "\t\t\t\"oktasaš\" A \"<oktasaš>\"\n",
            "\t\"doaibma\" N \"< doaimmaidge>\"\n",
            "\t\t\"oktasaš\" A \"<oktasaš>\"\n",
        )
    );
}

// [hfst/hfst#483] hfst-tokenize hung / went O(n^2) on large single input
// sentences. Root cause: PmatchContainer::initialize_input segments the FIRST
// grapheme once per input position, but did so by validating the WHOLE
// remaining tail (`std::str::from_utf8(&buf[p..])`) on every position — O(n)
// work per position, O(n^2) over the line. nByte_grapheme_bytes must depend
// only on the leading grapheme, not on the tail.
//
// The tail-independence is asserted deterministically (no timing): the fix
// only ever inspects a bounded prefix, so a leading grapheme followed by
// arbitrary — even invalid-UTF-8 — bytes still yields that grapheme's length.
// The old whole-tail version passed the entire slice through
// `from_utf8(..).unwrap_or("")`, so a single invalid byte anywhere in the tail
// collapsed the answer to 0 (and it scanned the whole tail besides). That makes
// the invalid-tail cases below fail loudly on the quadratic code without relying
// on wall-clock, and they double as a correctness lock: the walk must not be
// derailed by later bytes.
#[test]
fn n_byte_grapheme_bytes_reads_only_leading_cluster() {
    use hfst::pmatch::nByte_grapheme_bytes;

    // Empty slice: no complete cluster.
    assert_eq!(nByte_grapheme_bytes(b""), 0);

    // Leading grapheme, then a long VALID tail that must not change the answer.
    let valid: &[(&str, i32)] = &[
        ("a", 1),
        ("é", 2),                  // NFC single codepoint (2 bytes)
        ("e\u{0301}", 3),          // e + combining acute = one 3-byte cluster
        ("\u{1F1F3}\u{1F1F4}", 8), // 🇳🇴 regional-indicator pair = one 8-byte cluster
        (" ", 1),
    ];
    for &(head, expected) in valid {
        let mut whole = String::from(head);
        whole.push_str(&"z".repeat(4096));
        assert_eq!(
            nByte_grapheme_bytes(whole.as_bytes()),
            expected,
            "valid leading {head:?} with a 4 KiB tail must stay {expected}"
        );
    }

    // Leading grapheme, then INVALID UTF-8 bytes. The bounded prefix is still
    // valid, so the leading grapheme is returned; the old whole-tail impl
    // returned 0 here (whole-slice from_utf8 failed).
    for &(head_bytes, expected) in &[
        (b"a" as &[u8], 1),
        (&[0xC3, 0xA5], 2), // 'é'
    ] {
        let mut buf = head_bytes.to_vec();
        buf.extend(std::iter::repeat_n(0xFFu8, 4096)); // invalid tail
        assert_eq!(
            nByte_grapheme_bytes(&buf),
            expected,
            "leading grapheme must be read past an invalid-UTF-8 tail"
        );
    }
}

// [hfst/hfst#483] End-to-end: a large single line (no newlines) must tokenize
// correctly — the whole line goes through initialize_input in one locate() call,
// the exact shape that used to hang. We assert the output is right (every
// matching token appears the expected number of times), which also exercises
// that the fixed bounded-prefix segmentation preserves matching behaviour at
// scale. Sized to stay quick with the O(n) walk.
#[test]
fn locate_large_single_line_tokenizes_correctly() -> Result<(), hfst::error::Error> {
    let mut compiler = PmatchCompiler::<StdVectorFst>::new();
    let defs = compiler.compile("Define TOP [{cat} | {dog}] EndTag(w) ;\n")?;
    let top = defs.get("TOP").expect("no TOP in pmatch result");
    let top_owned = HfstTransducer::<Transducer<WeightedTables>>::new_from_basic(&top.to_basic()?)?;
    let mut container = PmatchContainer::new_from_hfst_transducers(vec![top_owned])?;

    let reps = 20_000usize;
    let line = "cat dog xyz ".repeat(reps); // ~240 KB, no newline

    let locations = container.locate(&line, 0.0, hfst::transducer::INFINITE_WEIGHT);

    let mut cats = 0usize;
    let mut dogs = 0usize;
    for lv in &locations {
        if let Some(loc) = lv.first() {
            match loc.output.as_str() {
                "cat" => cats += 1,
                "dog" => dogs += 1,
                _ => {}
            }
        }
    }
    assert_eq!(cats, reps, "every 'cat' token should be located");
    assert_eq!(dogs, reps, "every 'dog' token should be located");
    Ok(())
}

// Regression for hfst/hfst#500: `hfst-tokenise --xerox` must lay out each
// cohort exactly like `hfst-lookup`'s xerox format —
//   input<TAB>output<TAB><weight, six decimals>
// for every analysis, `input<TAB>input+?<TAB>inf` for an unanalysable form,
// and a single blank line after each cohort. The port previously (like the
// C++) printed no weight column by default (and default float formatting under
// --print-weight), dropped the weight on the `+?` line, and emitted a second
// trailing blank line per input.
#[test]
fn xerox_output_matches_lookup_layout() -> Result<(), hfst::error::Error> {
    use hfst::pmatch_tokenize::{
        OutputFormat, TokenizeSettings, match_and_print, print_nonmatching_sequence,
    };

    // A tiny analyser embedded in a pmatch TOP: cat -> cat+N / cat+V, dog -> dog+N.
    let src = "Define TOP [{cat}:{cat+N} | {cat}:{cat+V} | {dog}:{dog+N}] EndTag(w) ;\n";
    let mut compiler = PmatchCompiler::<StdVectorFst>::new();
    let defs = compiler.compile(src)?;
    let top = defs.get("TOP").expect("no TOP in pmatch result");
    let top_owned = HfstTransducer::<Transducer<WeightedTables>>::new_from_basic(&top.to_basic()?)?;
    let mut container = PmatchContainer::new_from_hfst_transducers(vec![top_owned])?;
    container.set_single_codepoint_tokenization(true);

    // print_all mirrors hfst-lookup, which always emits a line for unanalysable
    // input; the weight column, by contrast, is unconditional in xerox now.
    let settings = TokenizeSettings {
        output_format: OutputFormat::xerox,
        print_all: true,
        ..TokenizeSettings::default()
    };

    // A cohort with two equal-weight analyses: both weights printed as six
    // decimals, exactly one blank line closing the cohort (no double blank).
    let mut out: Vec<u8> = Vec::new();
    match_and_print(&mut container, &mut out, "cat", &settings);
    let out = String::from_utf8_lossy(&out).into_owned();
    assert!(
        out.contains("cat\tcat+N\t0.000000\n"),
        "expected `cat<TAB>cat+N<TAB>0.000000`, got:\n{out:?}"
    );
    assert!(
        out.contains("cat\tcat+V\t0.000000\n"),
        "expected `cat<TAB>cat+V<TAB>0.000000`, got:\n{out:?}"
    );
    // The two analyses, then a single blank line, then EOF: no spurious second
    // blank line, and no weightless / default-formatted `\t0` field.
    assert!(
        !out.contains("\t0\n") && !out.contains("\n\n\n"),
        "unexpected default-formatted weight or double blank line:\n{out:?}"
    );
    assert!(
        out.ends_with("\n\n") && !out.ends_with("\n\n\n"),
        "each cohort must close with exactly one blank line:\n{out:?}"
    );

    // A single-analysis cohort: `dog<TAB>dog+N<TAB>0.000000` then one blank line.
    let mut out: Vec<u8> = Vec::new();
    match_and_print(&mut container, &mut out, "dog", &settings);
    let out = String::from_utf8_lossy(&out).into_owned();
    assert_eq!(out, "dog\tdog+N\t0.000000\n\n", "single-analysis cohort");

    // An unanalysable form: `input<TAB>input+?<TAB>inf`, matching hfst-lookup's
    // `%i\t%i+?\t%w` with an infinite weight.
    let mut out: Vec<u8> = Vec::new();
    print_nonmatching_sequence("bird", &mut out, &settings);
    let out = String::from_utf8_lossy(&out).into_owned();
    assert_eq!(out, "bird\tbird+?\tinf\n", "unanalysable xerox layout");

    Ok(())
}

// Regression for upstream hfst#562: `keep_n_best_weight` used to count the
// unknown (" ??") tokenised-but-unanalysed placeholder as a weight class.
// Because that placeholder sits at the best (lowest) weight, `--weight-classes
// 1` then kept ONLY the unknown and dropped every genuine analysis whose weight
// was non-zero, so the tokeniser wrongly reported "unknown". The unknown
// placeholder must be passed through uncounted (like an empty output), leaving
// the real, best-weight-class analysis to survive.
#[test]
fn keep_n_best_weight_ignores_unknown_reading_562() {
    use hfst::pmatch::Location;
    use hfst::pmatch_tokenize::{TokenizeSettings, keep_n_best_weight};

    let loc = |output: &str, weight: f32| Location {
        input: "cat".to_string(),
        output: output.to_string(),
        weight,
        ..Location::default()
    };
    let outputs = |v: &[Location]| -> Vec<String> { v.iter().map(|l| l.output.clone()).collect() };

    // The unknown " ??" reading is the best-weight (0.0) entry (dedupe sorts by
    // weight when print_weights is on); the sole real analysis has weight 2.5.
    let locations = vec![loc("cat ??", 0.0), loc("cat+N", 2.5)];

    let s = TokenizeSettings {
        print_weights: true,
        max_weight_classes: 1,
        ..TokenizeSettings::default()
    };
    let kept = keep_n_best_weight(&locations, &s);
    assert!(
        outputs(&kept).iter().any(|o| o == "cat+N"),
        "the real non-zero-weight analysis must survive --weight-classes 1, got {:?}",
        outputs(&kept)
    );

    // A genuine second weight class must still be trimmed by --weight-classes 1
    // (the unknown placeholder does not consume the single allowed class).
    let with_second = vec![loc("cat ??", 0.0), loc("cat+N", 2.5), loc("cat+V", 3.5)];
    let kept2 = keep_n_best_weight(&with_second, &s);
    assert!(
        outputs(&kept2).iter().any(|o| o == "cat+N"),
        "best real class must survive, got {:?}",
        outputs(&kept2)
    );
    assert!(
        !outputs(&kept2).iter().any(|o| o == "cat+V"),
        "the second real weight class must be trimmed by --weight-classes 1, got {:?}",
        outputs(&kept2)
    );
}

// [spec:hfst:sem:xfst-cmd.pmatch-quotient-subtract/test]
// Left quotient and the side subtractions compute their result rather than
// an empty network.
#[test]
fn quotient_and_side_subtractions() -> Result<(), hfst::error::Error> {
    let top = |src: &str| -> Result<HfstTransducer<StdVectorFst>, hfst::error::Error> {
        let mut c = PmatchCompiler::<StdVectorFst>::new();
        let defs = c.compile(&format!("Define TOP {src} ;\n"))?;
        Ok(defs.get("TOP").expect("TOP").clone())
    };
    for (got, want) in [
        ("[a] \\\\\\ [{abc} | {ad} | e]", "[{bc} | d]"),
        ("[a:x | b:y] .-u. [a]", "[b:y]"),
        ("[a:x | b:y] .-l. [y]", "[a:x]"),
    ] {
        assert!(top(got)?.compare(&top(want)?, true)?, "{got} is not {want}");
    }
    Ok(())
}

// A script that does not parse, or that inserts a definition it never makes,
// is an error, never an empty ruleset.
#[test]
fn uncompilable_scripts_are_errors() {
    for src in ["Define Word L( ;\n", "Define TOP Ins(Foo) ;\n"] {
        let mut c = PmatchCompiler::<StdVectorFst>::new();
        assert!(c.compile(src).is_err(), "{src:?} compiled");
    }
}

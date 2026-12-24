// A DHFST tokeniser against the optimized-lookup archive it was written from:
// the same matches from both, however either is loaded.
use std::collections::HashMap;
use std::sync::Arc;

use hfst::depth::on_compile_stack;
use hfst::dhfst_tokeniser_writer::{TokeniserOptions, WrittenTokeniser, write_archive};
use hfst::file_resolver::{FileResolver, MemoryFiles};
use hfst::hfst_data_types::ImplementationType;
use hfst::hfst_output_stream::HfstOutputStream;
use hfst::hfst_transducer::HfstTransducer;
use hfst::pmatch::PmatchContainer;
use hfst::pmatch_compiler::{self, PmatchCompiler};
use hfst::pmatch_core::PmatchCore;
use hfst::transducer::INFINITE_WEIGHT;
use hfst_openfst::StdVectorFst;

type Definitions = HashMap<String, HfstTransducer<StdVectorFst>>;

fn definitions(grammar: &str) -> Definitions {
    PmatchCompiler::<StdVectorFst>::new()
        .compile(grammar)
        .expect("the grammar compiles")
}

/// What `hfst pmatch2fst` writes for `definitions`.
fn archive(mut definitions: Definitions) -> Vec<u8> {
    let files = MemoryFiles::default();
    let sink = files.create("archive").expect("memory takes a file");
    let mut stream = HfstOutputStream::from_writer(sink, ImplementationType::HFST_OLW_TYPE, true)
        .expect("an optimized-lookup stream");
    pmatch_compiler::write_archive(&mut definitions, &mut stream, false, &mut std::io::sink())
        .expect("the archive writes");
    stream.close();
    files.get("archive").expect("the archive was written")
}

fn tokeniser(archive: &[u8]) -> WrittenTokeniser {
    write_archive(archive.to_vec(), &TokeniserOptions::default()).expect("the tokeniser writes")
}

/// Fifty words, and any word at all: every state of the words goes on to the
/// second on every letter.
fn letters() -> String {
    let words: Vec<String> = (0..50)
        .map(|n| {
            let word: String = "etaoinshrdlu"
                .chars()
                .cycle()
                .skip(n)
                .step_by(5)
                .take(9)
                .collect();
            format!("{{{word}}}:{{{word}+W{n}}}")
        })
        .collect();
    let letters: Vec<String> = ('a'..='z').map(|c| c.to_string()).collect();
    format!(
        "Define TOP [[{}] | [[{}]+ 0:{{+Guess}}]::3] EndTag(w) ;\n",
        words.join(" | "),
        letters.join(" | ")
    )
}

/// Grammars that use every way a match goes through a net, each with a text.
fn cases() -> Vec<(String, &'static str)> {
    let flags = "set need-separators off\n\
        Define flag \"@P.One.ON@\" | \"@P.Two.ON@\" | \"@U.One.ON@\" ;\n";
    [
        // Lists, contexts, and a net called by name.
        "Define Animal [{cat}:{cat+N} | {dog}:{dog+N} | {blåbær}:{blåbær+N}] ;\n\
         Define Word Lst({abcdefø})+ ;\n\
         Define TOP [Ins(Animal) | Word 0:{ ??}::10] LC(Whitespace | #) RC(Whitespace | #) EndTag(w) ;\n",
        // Readings of one weight, whose order is the arcs'.
        "Define TOP [{saw}:{see+V} | {saw}:{saw+N} | {saw}:{saw+V} | {sawn}:{see+Adj}::2] EndTag(w) ;\n",
        // Negative contexts, and an exclusionary list.
        "Define TOP [{ab} NRC({c}) | {b} NLC({a}) | Exc({ab})] EndTag(w) ;\n",
        // A loop that reads nothing.
        "set need-separators off\n\
         Define TOP [{a} | 0:{x}]* {b} EndTag(w) ;\n",
        // Unknown symbols and identities.
        "Define TOP [? {x} | {y} \\{z} ] EndTag(w) ;\n",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain([
        format!("{flags}Define TOP [flag* {{ab}} flag* {{c}} | {{a}} \"@R.One.ON@\" {{bd}}] EndTag(w) ;\n"),
        letters(),
    ])
    .map(|grammar| {
        let text = "cat fade dog. blåbær bl saw sawn ab abc b c abd xx y ỷ. aab \
                    etaoinshr tnlastnia zebra ETAOIN snowman ☃ eta";
        (grammar, text)
    })
    .collect()
}

/// Everything a match over `core` finds in `text`.
fn located(core: hfst::error::Result<PmatchCore>, text: &str) -> String {
    let core = match core {
        Ok(core) => Arc::new(core),
        Err(e) => return e.to_string(),
    };
    let mut found = String::new();
    for single_codepoints in [true, false] {
        let mut run = PmatchContainer::from_core(Arc::clone(&core));
        run.set_single_codepoint_tokenization(single_codepoints);
        found += &format!("multichar {}\n", run.has_multichar_input_symbols());
        for l in run.locate(text, 0.0, INFINITE_WEIGHT).iter().flatten() {
            found += &format!(
                "{}+{}|{}|{}|{}|{}|{}|{:?}|{:?}\n",
                l.start,
                l.length,
                l.input,
                l.output,
                l.tag,
                l.middle,
                l.weight,
                l.input_symbol_strings,
                l.output_symbol_strings
            );
        }
    }
    found
}

/// One question put to an archive and to the tokeniser written from it.
struct Both {
    asked: String,
    archive: String,
    tokeniser: String,
}

fn agree(both: Vec<Both>) -> Result<(), String> {
    match both.iter().find(|both| both.archive != both.tokeniser) {
        Some(Both {
            asked,
            archive,
            tokeniser,
        }) => Err(format!(
            "{asked}\nthe archive:\n{archive}\nthe tokeniser:\n{tokeniser}"
        )),
        None => Ok(()),
    }
}

// [spec:hfst:sem:dhfst.tokeniser-runtime/test]
// [spec:hfst:sem:dhfst.tokeniser-source/test]
#[test]
fn a_tokeniser_matches_as_its_archive_does() -> Result<(), String> {
    fn step() -> Vec<Both> {
        on_compile_stack(|| {
            cases()
                .into_iter()
                .flat_map(|(grammar, text)| {
                    let archive = archive(definitions(&grammar));
                    let bytes = tokeniser(&archive).bytes;
                    let expected = located(PmatchCore::from_stream(&mut &archive[..]), text);
                    [
                        (
                            "copied",
                            located(PmatchCore::from_stream(&mut &bytes[..]), text),
                        ),
                        ("in place", located(PmatchCore::from_bytes(bytes), text)),
                    ]
                    .map(|(how, tokeniser)| Both {
                        asked: format!("{how}: {grammar}"),
                        archive: expected.clone(),
                        tokeniser,
                    })
                })
                .collect()
        })
    }
    agree(step())
}

// [spec:hfst:sem:dhfst.tokeniser-rows/test]
#[test]
fn states_with_repeated_arcs_borrow_them() -> Result<(), String> {
    /// How a grammar whose states repeat their arcs is stored.
    struct Stored {
        rows: usize,
        borrowing: usize,
        states: usize,
        archive: usize,
        tokeniser: usize,
    }

    fn borrowed(
        Stored {
            rows,
            borrowing,
            states,
            archive,
            tokeniser,
        }: Stored,
    ) -> Result<(), String> {
        let most_borrow = rows > 0 && 2 * borrowing > states;
        if most_borrow && 4 * tokeniser < archive {
            return Ok(());
        }
        Err(format!(
            "{borrowing} of {states} states borrow from {rows} rows, and {archive} bytes became {tokeniser}"
        ))
    }
    fn step() -> Stored {
        let archive = on_compile_stack(|| archive(definitions(&letters())));
        let written = tokeniser(&archive);
        Stored {
            rows: written.rows,
            borrowing: written.borrowing_states,
            states: written.states,
            archive: archive.len(),
            tokeniser: written.bytes.len(),
        }
    }
    borrowed(step())
}

/// The sections of a DHFST file but `meta`.
fn sections(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let word = |at: usize| {
        let word = u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"));
        usize::try_from(word).expect("an extent")
    };
    let count = u32::from_le_bytes(bytes[12..16].try_into().expect("four bytes")) as usize;
    (0..count)
        .map(|k| {
            let at = 24 + 24 * k;
            let (start, len) = (word(at + 8), word(at + 16));
            let tag = String::from_utf8_lossy(&bytes[at..at + 4]).into_owned();
            (tag, bytes[start..start + len].to_vec())
        })
        .filter(|(tag, _)| tag != "meta")
        .collect()
}

// [spec:hfst:sem:dhfst.tokeniser-write/test]
// [spec:hfst:sem:dhfst.tokeniser-layout/test]
#[test]
fn a_tokeniser_is_written_one_way() -> Result<(), String> {
    fn same(ways: Vec<(String, Vec<u8>, Vec<u8>)>) -> Result<(), String> {
        for (way, one, other) in ways {
            if sections(&one) != sections(&other) {
                return Err(format!("{way} gives other bytes"));
            }
        }
        Ok(())
    }
    fn step() -> Vec<(String, Vec<u8>, Vec<u8>)> {
        on_compile_stack(|| {
            (cases().into_iter())
                .flat_map(|(grammar, _)| {
                    let mut compiled = definitions(&grammar);
                    let archive = archive(definitions(&grammar));
                    let one = tokeniser(&archive).bytes;
                    let threads = TokeniserOptions {
                        threads: 1,
                        source_name: "other".to_owned(),
                    };
                    let single = write_archive(archive, &threads).expect("writes").bytes;
                    let direct = pmatch_compiler::write_tokeniser(
                        &mut compiled,
                        &threads,
                        false,
                        &mut std::io::sink(),
                    )
                    .expect("writes")
                    .expect("the grammar is not empty")
                    .bytes;
                    [
                        (format!("one thread: {grammar}"), one.clone(), single),
                        (format!("compiling: {grammar}"), one, direct),
                    ]
                })
                .collect()
        })
    }
    same(step())
}

// [spec:hfst:sem:dhfst.tokeniser-reader/test]
// [spec:hfst:req:table-residency.in-place/test]
#[test]
fn broken_tokenisers_are_refused_alike() -> Result<(), String> {
    fn step() -> Vec<Both> {
        fn verdict(loaded: hfst::error::Result<PmatchCore>) -> String {
            loaded.map_or_else(|e| e.to_string(), |_| "loaded".to_owned())
        }
        let whole = tokeniser(&on_compile_stack(|| archive(definitions(&letters())))).bytes;
        let cut = (0..whole.len())
            .step_by(41)
            .map(|end| (format!("cut to {end} bytes"), whole[..end].to_vec()));
        let turned = (0..whole.len()).map(|at| {
            let mut bytes = whole.clone();
            bytes[at] ^= 0xff;
            (format!("byte {at} turned over"), bytes)
        });
        cut.chain(turned)
            .map(|(asked, bytes)| Both {
                asked,
                archive: verdict(PmatchCore::from_stream(&mut &bytes[..])),
                tokeniser: verdict(PmatchCore::from_bytes(bytes)),
            })
            .collect()
    }
    agree(step())
}

// [spec:hfst:sem:dhfst.tokeniser-source/test]
// [spec:hfst:sem:dhfst.header+3/test]
#[test]
fn only_an_archive_becomes_a_tokeniser() -> Result<(), String> {
    fn refused(refusals: Vec<(Result<(), String>, &str)>) -> Result<(), String> {
        for (result, reason) in refusals {
            if !result.as_ref().is_err_and(|e| e.contains(reason)) {
                return Err(format!("{result:?} does not say {reason:?}"));
            }
        }
        Ok(())
    }
    fn step() -> Vec<(Result<(), String>, &'static str)> {
        let archive = archive(definitions("Define TOP {cat} EndTag(w) ;\n"));
        let written = tokeniser(&archive).bytes;
        let mut acceptor = written.clone();
        acceptor[5] = 2;
        let mut later = written.clone();
        later[6] = 2;
        let write = |bytes| {
            write_archive(bytes, &TokeniserOptions::default())
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        let load = |bytes| {
            PmatchCore::from_bytes(bytes)
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        vec![
            (write(written), "it is DHFST already"),
            (write(archive[..200].to_vec()), ""),
            (load(acceptor), "a tokeniser is type 3"),
            (load(later), "this reader reads version 1"),
        ]
    }
    refused(step())
}

// [spec:hfst:sem:dhfst.tokeniser-layout/test]
#[test]
fn nets_that_undo_compositions_are_kept() -> Result<(), String> {
    fn step() -> Vec<Both> {
        let mut defined = definitions("Define TOP [{ab}:{ef}] EndTag(w) ;\n");
        for (name, grammar) in [
            ("UNCOMPOSE LEFT x", "Define TOP {ab}:{cd} ;\n"),
            ("UNCOMPOSE RIGHT x", "Define TOP {cd}:{ef} ;\n"),
        ] {
            let net = definitions(grammar).remove("TOP").expect("there is a TOP");
            defined.insert(name.to_owned(), net);
        }
        let archive = archive(defined);
        let uncomposed = |core: hfst::error::Result<PmatchCore>| {
            let core = Arc::new(core.expect("it loads"));
            let mut run = PmatchContainer::from_core(core);
            let mut found = run.locate("ab cd", 0.0, INFINITE_WEIGHT);
            (found.iter_mut().flatten())
                .map(|location| {
                    run.uncompose(location);
                    format!(
                        "{}|{}|{}\n",
                        location.input, location.middle, location.output
                    )
                })
                .collect::<String>()
        };
        vec![Both {
            asked: "undoing a composition".to_owned(),
            tokeniser: uncomposed(PmatchCore::from_bytes(tokeniser(&archive).bytes)),
            archive: uncomposed(PmatchCore::from_bytes(archive)),
        }]
    }
    agree(step())
}

// [spec:hfst:sem:dhfst.tokeniser-meta/test]
#[test]
fn meta_says_what_was_written() -> Result<(), String> {
    /// The `meta` section, and how it should begin.
    struct Meta {
        told: String,
        expected: String,
    }
    fn begins_as_it_should(Meta { told, expected }: Meta) -> Result<(), String> {
        if told.starts_with(&expected) {
            Ok(())
        } else {
            Err(format!("{told} does not start with {expected}"))
        }
    }
    fn step() -> Meta {
        let archive = on_compile_stack(|| archive(definitions(&letters())));
        let options = TokeniserOptions {
            threads: 0,
            source_name: "a \"b\"".to_owned(),
        };
        let written = write_archive(archive, &options).expect("the tokeniser writes");
        let at = written.bytes.iter().rposition(|&b| b == b'{');
        Meta {
            told: String::from_utf8_lossy(&written.bytes[at.expect("a meta section")..])
                .into_owned(),
            expected: format!(
                "{{\"borrowing_states\":{},\"entries\":{},\"rows\":{},\
                 \"source\":\"a \\\"b\\\"\",\"states\":{},\"writer\":\"Divvun HFST v",
                written.borrowing_states, written.entries, written.rows, written.states
            ),
        }
    }
    begins_as_it_should(step())
}

// A pmatch archive read in place, out of bytes someone else holds, against the
// same archive copied out of a stream.
use std::sync::Arc;

use hfst::depth::on_compile_stack;
use hfst::file_resolver::{FileResolver, MemoryFiles};
use hfst::hfst_data_types::ImplementationType;
use hfst::hfst_output_stream::HfstOutputStream;
use hfst::pmatch::PmatchContainer;
use hfst::pmatch_compiler::{PmatchCompiler, write_archive};
use hfst::pmatch_core::PmatchCore;
use hfst::transducer::{
    INFINITE_WEIGHT, TableEntry, Transition, TransitionIndex, TransitionW, TransitionWIndex,
};
use hfst_openfst::StdVectorFst;

/// What `hfst pmatch2fst` writes for `grammar`.
fn archive(grammar: &str) -> Vec<u8> {
    let mut compiler = PmatchCompiler::<StdVectorFst>::new();
    let mut definitions = compiler.compile(grammar).expect("the grammar compiles");
    let files = MemoryFiles::default();
    let sink = files.create("archive").expect("memory takes a file");
    let mut stream = HfstOutputStream::from_writer(sink, ImplementationType::HFST_OLW_TYPE, true)
        .expect("an optimized-lookup stream");
    write_archive(&mut definitions, &mut stream, false, &mut std::io::sink())
        .expect("the archive writes");
    stream.close();
    files.get("archive").expect("the archive was written")
}

/// Words, a list, contexts and a net called by name, so an archive of two nets.
const GRAMMAR: &str = "\
Define Animal [{cat}:{cat+N} | {dog}:{dog+N} | {blåbær}:{blåbær+N}] ;
Define Word Lst({abcdefø})+ ;
Define TOP [Ins(Animal) | Word 0:{ ??}::10] LC(Whitespace | #) RC(Whitespace | #) EndTag(w) ;
";

/// An archive some way into the bytes that hold it, as one lies in a bundle.
struct Window {
    holder: Arc<Vec<u8>>,
    start: usize,
}

impl AsRef<[u8]> for Window {
    fn as_ref(&self) -> &[u8] {
        &self.holder[self.start..]
    }
}

/// The same question put to an archive read in place and to one copied.
struct Both {
    asked: String,
    in_place: String,
    copied: String,
}

fn agree(both: Vec<Both>) -> Result<(), String> {
    for Both {
        asked,
        in_place,
        copied,
    } in both
    {
        if in_place != copied {
            return Err(format!(
                "{asked}: {in_place:?} in place, {copied:?} when copied"
            ));
        }
    }
    Ok(())
}

// [spec:hfst:req:table-residency.in-place/test]
#[test]
fn tables_match_alike_in_place() -> Result<(), String> {
    fn located(core: PmatchCore, text: &str) -> String {
        PmatchContainer::from_core(Arc::new(core))
            .locate(text, 0.0, INFINITE_WEIGHT)
            .iter()
            .flatten()
            .map(|l| format!("{}|{}|{}|{}\n", l.start, l.input, l.output, l.weight))
            .collect()
    }
    fn step() -> Vec<Both> {
        let written = archive(GRAMMAR);
        let text = "cat fade dog. blåbær bl cat";
        // At every address an entry could be misaligned by.
        (0..12)
            .map(|start| {
                let mut holder = vec![0xff; start];
                holder.extend(&written);
                let window = Window {
                    holder: Arc::new(holder),
                    start,
                };
                let shared = PmatchCore::from_bytes(window).expect("loads in place");
                let copied =
                    PmatchCore::from_stream(&mut written.as_slice()).expect("loads from a stream");
                Both {
                    asked: format!("{start} bytes in"),
                    in_place: located(shared, text),
                    copied: located(copied, text),
                }
            })
            .collect()
    }
    agree(step())
}

// [spec:hfst:req:table-residency.in-place/test]
#[test]
fn broken_archives_are_refused_alike() -> Result<(), String> {
    fn step() -> Vec<Both> {
        fn verdict(loaded: hfst::error::Result<PmatchCore>) -> String {
            loaded.map_or_else(|e| e.to_string(), |_| "loaded".to_owned())
        }
        let written = archive(GRAMMAR);
        let mut broken: Vec<(String, Vec<u8>)> = (0..written.len())
            .step_by(7)
            .map(|end| (format!("cut to {end} bytes"), written[..end].to_vec()))
            .collect();
        broken.extend((0..written.len()).step_by(5).map(|at| {
            let mut bytes = written.clone();
            bytes[at] ^= 0xff;
            (format!("byte {at} turned over"), bytes)
        }));
        broken
            .into_iter()
            .map(|(asked, bytes)| Both {
                asked,
                copied: verdict(PmatchCore::from_stream(&mut bytes.as_slice())),
                in_place: verdict(PmatchCore::from_bytes(bytes)),
            })
            .collect()
    }
    agree(step())
}

// [spec:hfst:req:table-residency.in-place/test]
#[test]
fn a_core_in_place_holds_no_table() -> Result<(), String> {
    /// How long an archive's bytes are, how many the core over them allocated, and
    /// how many hold on to the bytes while it lives and after.
    struct Held {
        archive: usize,
        allocated: u64,
        during: usize,
        after: usize,
    }

    fn only_the_bytes_are_held(held: Vec<Held>) -> Result<(), String> {
        let mut before = None;
        for Held {
            archive,
            allocated,
            during,
            after,
        } in held
        {
            if (during, after) != (2, 1) {
                return Err(format!("{during} held the bytes, and {after} after"));
            }
            // The archives differ in their tables alone.
            if before.is_some_and(|b: u64| allocated > b + 1024) {
                return Err(format!(
                    "{allocated} bytes allocated for an archive of {archive}, {before:?} for a smaller"
                ));
            }
            before = Some(allocated);
        }
        Ok(())
    }

    fn step() -> Vec<Held> {
        // Ten words over one alphabet, of ten letters each and then a thousand.
        [10, 1_000]
            .into_iter()
            .map(|length: usize| {
                let words: Vec<String> = (0..10)
                    .map(|n| {
                        let word: String = ('a'..='z').cycle().skip(n).take(length).collect();
                        format!("{{{word}}}")
                    })
                    .collect();
                let grammar = format!(
                    "Define TOP [Lst({{abcdefghijklmnopqrstuvwxyz}}) | {}] EndTag(w) ;\n",
                    words.join(" | ")
                );
                let bytes = Arc::new(on_compile_stack(|| archive(&grammar)));
                let window = Window {
                    holder: Arc::clone(&bytes),
                    start: 0,
                };
                let mut core = None;
                let info =
                    allocation_counter::measure(|| core = PmatchCore::from_bytes(window).ok());
                let run = core.map(|core| PmatchContainer::from_core(Arc::new(core)));
                let during = Arc::strong_count(&bytes);
                drop(run);
                Held {
                    archive: bytes.len(),
                    allocated: info.bytes_total,
                    during,
                    after: Arc::strong_count(&bytes),
                }
            })
            .collect()
    }
    only_the_bytes_are_held(step())
}

// [spec:hfst:sem:transducer.hfst-ol.transition-w.transition-w-fn/test]
#[test]
fn every_kind_of_entry_reads_its_bytes() -> Result<(), String> {
    /// Each kind of table entry, read from the start of the same bytes.
    struct Entries {
        index: [u32; 2],
        weighted_index: [u32; 2],
        arc: [u32; 3],
        weighted_arc: [u32; 3],
        weight: f32,
    }

    fn step() -> Entries {
        let bytes = [1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0xc0, 0x3f];
        let index = TransitionIndex::from_bytes(&bytes);
        let weighted_index = TransitionWIndex::from_bytes(&bytes);
        let arc = Transition::from_bytes(&bytes);
        let weighted_arc = TransitionW::from_bytes(&bytes);
        Entries {
            index: [index.get_input_symbol().into(), index.get_target()],
            weighted_index: [
                weighted_index.get_input_symbol().into(),
                weighted_index.get_target(),
            ],
            arc: [
                arc.get_input_symbol().into(),
                arc.get_output_symbol().into(),
                arc.get_target(),
            ],
            weighted_arc: [
                weighted_arc.get_input_symbol().into(),
                weighted_arc.get_output_symbol().into(),
                weighted_arc.get_target(),
            ],
            weight: weighted_arc.get_weight(),
        }
    }
    fn fields_are_little_endian_and_packed(
        Entries {
            index,
            weighted_index,
            arc,
            weighted_arc,
            weight,
        }: Entries,
    ) -> Result<(), String> {
        let (an_index, an_arc) = ([0x0201, 0x0605_0403], [0x0201, 0x0403, 0x0807_0605]);
        if index == an_index
            && weighted_index == an_index
            && arc == an_arc
            && weighted_arc == an_arc
            && weight == 1.5
        {
            Ok(())
        } else {
            Err(format!(
                "indices {index:x?} and {weighted_index:x?}, arcs {arc:x?} and {weighted_arc:x?} weighing {weight}"
            ))
        }
    }
    fields_are_little_endian_and_packed(step())
}

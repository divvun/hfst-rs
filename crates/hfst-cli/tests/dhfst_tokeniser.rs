//! `hfst pmatch2fst -f dhfst` and `hfst fst2fst -f dhfst --dhfst-type
//! tokeniser` write the same tokeniser, and the tools that run an archive run
//! it as they do the archive.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn hfst() -> Command {
    Command::new(env!("CARGO_BIN_EXE_hfst"))
}

fn output(command: &mut Command) -> Output {
    command.output().expect("hfst runs")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// What a tool said: on standard output when it wrote its result to a file.
fn said(output: &Output) -> String {
    stderr(output) + &String::from_utf8_lossy(&output.stdout)
}

const GRAMMAR: &str = "Define Animal {cat}:{cat+N} | {dog}:{dog+N} ;\n\
     Define TOP Ins(Animal) EndTag(w) | [{saw}:{see+V} | {saw}:{saw+N}] EndTag(w) ;\n";

/// `source`, `archive` and `tokeniser` in a directory of the test's own.
struct Files {
    _dir: tempfile::TempDir,
    source: PathBuf,
    archive: PathBuf,
    tokeniser: PathBuf,
}

fn files() -> Files {
    let dir = tempfile::tempdir().expect("a directory");
    let path = |name: &str| dir.path().join(name);
    let files = Files {
        source: path("animals.pmscript"),
        archive: path("animals.pmhfst"),
        tokeniser: path("animals.dhfst"),
        _dir: dir,
    };
    std::fs::write(&files.source, GRAMMAR).expect("the script is written");
    let compiled = output(
        (hfst().arg("pmatch2fst").arg(&files.source))
            .arg("-o")
            .arg(&files.archive),
    );
    assert!(compiled.status.success(), "{}", stderr(&compiled));
    files
}

/// What a file holds before its `meta` section, whose place and length, in
/// the last record of the section table, is the only other thing it changes.
fn before_meta(path: &Path) -> Vec<u8> {
    let mut bytes = std::fs::read(path).expect("the file is there");
    let end = bytes
        .windows(2)
        .rposition(|two| two == b"{\"")
        .expect("a meta section");
    bytes.truncate(end);
    let count = u32::from_le_bytes(bytes[12..16].try_into().expect("four bytes")) as usize;
    bytes[24 * count..24 * count + 24].fill(0);
    bytes
}

/// The tools' options that write a tokeniser.
const CONVERT: [&str; 5] = ["fst2fst", "-f", "dhfst", "--dhfst-type", "tokeniser"];
const COMPILE: [&str; 3] = ["pmatch2fst", "--format", "dhfst"];

// [spec:hfst:sem:dhfst.pmatch2fst/test]
// [spec:hfst:sem:dhfst.fst2fst+3/test]
#[test]
fn both_tools_write_the_same_tokeniser() -> Result<(), String> {
    /// What a tool said, and what it wrote but for the `meta` section.
    struct Written {
        said: String,
        bytes: Vec<u8>,
    }
    fn same(written: [Written; 2]) -> Result<(), String> {
        let [converted, compiled] = written;
        for Written { said, .. } in [&converted, &compiled] {
            if !said.contains("all equal to the source") {
                return Err(format!("no report: {said}"));
            }
        }
        if converted.bytes != compiled.bytes {
            return Err("the tools write different tokenisers".to_owned());
        }
        Ok(())
    }
    fn step() -> [Written; 2] {
        let files = files();
        [(&CONVERT[..], &files.archive), (&COMPILE, &files.source)].map(|(args, input)| {
            let ran = output(
                (hfst().args(args).arg("-v").arg(input))
                    .arg("-o")
                    .arg(&files.tokeniser),
            );
            assert!(ran.status.success(), "{args:?}: {}", stderr(&ran));
            Written {
                said: said(&ran),
                bytes: before_meta(&files.tokeniser),
            }
        })
    }
    same(step())
}

// [spec:hfst:sem:dhfst.tokeniser-runtime/test]
#[test]
fn the_tools_run_it_as_its_archive() -> Result<(), String> {
    /// What a tool prints with an archive, and with the tokeniser made of it.
    struct Printed {
        tool: String,
        archive: String,
        tokeniser: String,
    }
    fn alike(printed: Vec<Printed>) -> Result<(), String> {
        for Printed {
            tool,
            archive,
            tokeniser,
        } in printed
        {
            if tokeniser != archive || !archive.contains("cat") {
                return Err(format!("{tool}: {tokeniser} and not {archive}"));
            }
        }
        Ok(())
    }
    fn step() -> Vec<Printed> {
        let files = files();
        let converted = output(
            (hfst().args(CONVERT).arg(&files.archive))
                .arg("-o")
                .arg(&files.tokeniser),
        );
        assert!(converted.status.success(), "{}", stderr(&converted));
        let text = files.source.with_extension("txt");
        std::fs::write(&text, "cat saw dog. dogs\n").expect("the text is written");
        let printed = |tool: &[&str], tokeniser: &Path| {
            let stdin = std::fs::File::open(&text).expect("the text is there");
            let run = output(hfst().args(tool).arg(tokeniser).stdin(stdin));
            assert!(run.status.success(), "{tool:?}: {}", stderr(&run));
            String::from_utf8(run.stdout).expect("the tokens are UTF-8")
        };
        [&["tokenise", "-g"][..], &["tokenise"], &["pmatch"]]
            .into_iter()
            .map(|tool| Printed {
                tool: tool.join(" "),
                archive: printed(tool, &files.archive),
                tokeniser: printed(tool, &files.tokeniser),
            })
            .collect()
    }
    alike(step())
}

// [spec:hfst:sem:dhfst.pmatch2fst/test]
// [spec:hfst:sem:dhfst.fst2fst+3/test]
#[test]
fn nothing_is_written_when_refused() -> Result<(), String> {
    struct Refusal {
        asked: String,
        reason: &'static str,
        succeeded: bool,
        said: String,
        wrote: bool,
    }
    fn refused(refusals: Vec<Refusal>) -> Result<(), String> {
        for Refusal {
            asked,
            reason,
            succeeded,
            said,
            wrote,
        } in refusals
        {
            if succeeded || wrote || !said.contains(reason) {
                return Err(format!("{asked}: wrote {wrote}, and said {said}"));
            }
        }
        Ok(())
    }
    fn step() -> Vec<Refusal> {
        let files = files();
        [
            (
                [&CONVERT[..], &["-Q"]].concat(),
                &files.archive,
                "-Q does not apply",
            ),
            (
                [&CONVERT[..], &["--unbounded-fallback"]].concat(),
                &files.archive,
                "errmodel",
            ),
            (CONVERT.to_vec(), &files.source, "header"),
            (
                vec!["pmatch2fst", "-f", "foma"],
                &files.source,
                "--format takes",
            ),
        ]
        .into_iter()
        .map(|(args, input, reason)| {
            let ran = output(
                (hfst().args(&args).arg(input))
                    .arg("-o")
                    .arg(&files.tokeniser),
            );
            Refusal {
                asked: args.join(" "),
                reason,
                succeeded: ran.status.success(),
                said: stderr(&ran),
                wrote: files.tokeniser.exists(),
            }
        })
        .collect()
    }
    refused(step())
}

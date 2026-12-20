---
id [dec:hfst:archive-tables]
epitome "A pmatch archive's tables stay in the archive's bytes, laid out as on disk, and an entry is decoded each time it is read. Loading a tokeniser copies no table, so it holds about as much as its archive and loads in about the time it takes to check the tables."
state @decided
category @executive
scope {
    elements ()
    rules (
        [spec:hfst:req:table-residency.archive-tables]
        [spec:hfst:req:table-residency.untrusted-size-fields]
        [spec:hfst:req:table-residency.single-copy-load]
    )
}
author "Robert Reynolds"
decided_at "2026-12-20T00:00:00Z"
alternatives (
    {
        option "Keep decoding each table into one exactly sized vector of entries, as table-copy-elimination left it."
        rejected_because "The vector is a second copy as large as the archive, and since a header's count cannot be trusted with one up-front allocation, it grows by doubling while it is read: the 395 MB Russian GiellaLT tokeniser peaked at 1,007 MB natively. In WebAssembly the heap never shrinks, so the peak is what a page keeps, and the bytes the package was handed are a third copy: readTokeniser grew the heap by 1,426 MB. Decoding every entry was also most of the load time."
    }
    {
        option "Map the archive's file into memory."
        rejected_because "It needs unsafe code, which the library forbids, and a file. The packages load from bytes and never from paths, and WebAssembly has no files to map. Keeping the bytes gives the same residency to every caller, whether the bytes came from a file, a stream or a package."
    }
    {
        option "Hold the bytes as Arc<[u8]> rather than Arc<Vec<u8>>."
        rejected_because "Turning a Vec<u8> into an Arc<[u8]> copies it, which is the copy this decision removes. An Arc<Vec<u8>> takes the caller's buffer as it is, at the cost of one more pointer to follow on each read, and tokenising measures as fast as before."
    }
    {
        option "Validate entries lazily, on first use, rather than at load."
        rejected_because "The runtime follows symbol numbers and targets from the tables into the alphabet's vectors and back into the tables, and the library may not panic whatever its input. Checking every entry once, where the archive can still be named, keeps that guarantee; it is now most of the load time."
    }
)
consequences {
    accepted (
        "read_tokeniser in hfst-embed takes its bytes by value, so the WebAssembly and Swift bindings hand over the buffer they already hold and Python copies its bytes once, without the GIL. PmatchCore::from_bytes and PmatchContainer::new_from_bytes are new, and from_stream reads the stream whole and goes through them."
        "Every entry is decoded when it is read. The walk reads each arc once for all its fields, and the decoders are inlined, so tokenising runs as fast as before."
        "The archive's other sections stay resident with its tables: the alphabets, which each net repeats, and the uncompose nets, which are also decoded into transducers of their own. They are small beside the tables."
        "A table built in memory rather than read, by a compile or from a transducer, is packed into the same layout, one copy beside the entries it is built from until they are dropped."
    )
    deferred (
        "Plain optimized-lookup transducers (TransducerTable, read by hfst lookup and readTransducer) still decode into vectors. The same layout would serve them as a third table pair behind TransducerTablesInterface, but their loads are a fraction of the tokeniser's, and nothing here measures them."
        "The Python and Swift packages are not measured; they share the WebAssembly package's load path through hfst-embed."
    )
}
codifies ([spec:hfst:req:table-residency.archive-tables])
establishes ()
---

## Rationale

The tokeniser is the largest asset a Giella pipeline loads, and in a browser
it decides whether a page can load one at all. Measured on the Russian GiellaLT
tokeniser (`tokeniser-disamb-gt-desc.pmhfst`, 395 MB), each the median of
three runs:

| | before | after |
|---|---|---|
| `hfst tokenize`: load | 0.23 s | 0.11 s |
| `hfst tokenize`: peak resident memory, loading | 1,007 MB | 431 MB |
| `hfst tokenize`: tokenising a 67,566-character page | 0.46 s | 0.46 s |
| `readTokeniser` (Chromium, `-O3` build): load | 476 ms | 295 ms |
| `readTokeniser`: heap growth | 1,426 MB | 401 MB |
| `tokenise`, the same page | 509 ms | 500 ms |

The output is byte for byte the same, natively and in WebAssembly.

An archive is almost all table, already laid out as the lookup reads it, so
the bytes the loader is handed are a complete copy of what the runtime needs.
Decoding them into entries buys nothing that decoding an entry when it is read
does not, once the decoder is inlined and the walk reads each arc once. The
copy it cost was as large as the archive, and twice that while it grew.

This finishes what `table-copy-elimination` began from the other end. That
work removed the copies made after a table was read; this removes the one made
while reading it, and with it the growth overshoot `single-copy-load` had to
release afterwards. A corrupt count is still turned down before anything is
allocated: a table is a range of bytes already in hand, and a count that runs
past their end is refused by a length check rather than discovered by a short
read.

Memory-mapped tables, retired in the `runtime-residency` program, are not
revived here. That program shares one core between threads, which is the right
answer to many workers loading the same model. This decision is about what one
load costs, which sharing cannot reduce, and it needs neither files nor unsafe
code.

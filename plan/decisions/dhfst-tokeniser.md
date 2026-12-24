---
id [dec:hfst:dhfst-tokeniser]
epitome "A tokeniser can be written as DHFST type 3: its states borrow whole answers, all their arcs on a symbol in order, from one row each, a match reads the tables in place, and optimized lookup stays the default until every program that loads tokenisers reads both."
state @tentative
category @existence
scope {
    rules ([spec:hfst:sem:dhfst.tokeniser-layout] [spec:hfst:sem:dhfst.tokeniser-reader] [spec:hfst:sem:dhfst.tokeniser-runtime])
}
author "brendan@necessary.nu"
alternatives (
    {
        option "The DHFST error model (type 1) as it is, default records and all."
        rejected_because "Its reader answers for a pair of symbols, from the state's own entries, a default record or a chain of up to four fallbacks. A match asks for all arcs on an input symbol and tries them in order, and the order in which it finds readings decides between readings of one weight. Arcs merged from three places have no order the source had. Its writer also builds a table of states times symbols squared, 590 GB for Nynorsk's analyser."
    }
    {
        option "The DHFST acceptor (type 2)."
        rejected_because "Every arc's output is its input, so it cannot hold an analysis."
    }
    {
        option "Optimized lookup with the arcs that states repeat stored once, which older programs could read."
        rejected_because "It leaves the index table, 1.5 of Nynorsk's 2.5 GiB, as it is: every state still has an index entry for each symbol."
    }
    {
        option "Optimized lookup's index table with a fallback state added to each state."
        rejected_because "Rows that all have arcs on the same symbols pack badly into one another, and a state's few entries of its own lie as far apart as their symbols' numbers."
    }
    {
        option "Rows that borrow from other rows."
        rejected_because "One step finds an arc in at most two places. The rows are one of the smallest sections already, so a second step would slow every miss to save next to nothing."
    }
    {
        option "The HFST3 header with a new type in it."
        rejected_because "The runtimes there are only warn of a type they do not expect, and go on to read the tables as optimized lookup. They refuse a file that does not start with HFST before anything else."
    }
)
consequences {
    accepted (
        "A program built with an earlier hfst refuses such a file with 'transducer header error', which does not say that the file is newer than the program."
        "The walk is compiled once for each kind of table, so that neither pays for the other."
        "Tools that read an archive as a stream of transducers, such as hfst head and hfst fst2txt, do not read a DHFST tokeniser."
        "Type 3 is taken in divvunspell's numbering of DHFST types too."
    )
    deferred (
        "Making it what hfst pmatch2fst writes by default, once divvun-runtime, the grammar workers, the apps and the hfst packages that are out read it."
        "Compiling a tokeniser without building optimized lookup first."
    )
}
edges {
    related_to ([dec:hfst:thfst-backend])
}
codifies ([spec:hfst:sem:dhfst.tokeniser-layout] [spec:hfst:sem:dhfst.tokeniser-reader] [spec:hfst:sem:dhfst.tokeniser-runtime])
establishes ()
---

## Rationale

An analyser whose dictionary has a pattern such as "any letters" has, in most
of its states, the same hundred or so arcs to the same few targets, and a
giellacg tokeniser holds the analyser several times. In optimized lookup each
of those arcs is an index entry and a transition of every state, and the index
table is a quarter full. The tables come to 1.3 GiB for Finnish and 2.5 for
Nynorsk, over what GitHub takes as one file, and to 371 MiB for Northern Sámi,
which phones download.

What makes borrowing safe in a tokeniser is what is borrowed: an answer to the
only question a match asks. The arcs behind an entry are the source's, in the
source's order, wherever the entry is found, so no choice of rows can change a
match, and the writer checks every answer of every state against the source
before it writes a byte.

A row has a cell for each symbol that any row has arcs on, so a borrowed entry
takes one read more than an own one. Most arcs copy a letter at no weight, and
such an arc is its entry: a match goes from state to state without looking
anything else up.

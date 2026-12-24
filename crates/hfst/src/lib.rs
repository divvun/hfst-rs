//! 'hfst' — the literal 1:1 port of 'libhfst/src'.
//!
//! Per the Wave-2 plan, the whole of 'libhfst/src' is ported into this single
//! crate (one Rust module per C++ file), because the C++ sources form
//! cross-file cycles that no layered crate split can express but intra-crate
//! modules can. The dormant 'hfst-types'/'-core'/'-ol' crates remain as Wave-4
//! redistribution targets; 'hfst-openfst' (the rustfst adapter) is the real
//! downstream backend dependency.
//!
//! Faithfulness over idiom: C++ identifiers are kept verbatim (hence the
//! crate-wide naming lints below) and bugs are preserved, but the library is
//! now free of `unsafe`: every raw-pointer idiom the C++ used has been
//! rewritten in safe Rust (owned values, shared `Arc` handles, disjoint
//! borrows, `&mut` where a lookup genuinely mutates).

#![allow(non_snake_case)]
#![allow(non_camel_case_types)]
#![allow(non_upper_case_globals)]
// The hfst library contains no `unsafe`; `forbid` keeps it that way (a module
// cannot opt back in with a local `#[allow]`).
#![forbid(unsafe_code)]
// Bare `.unwrap()` is banned in library code: assert a genuine invariant with
// `.expect("why it holds")`, propagate a real error with `?`. A `deny` lint —
// not a hand-swept convention — is what keeps it at zero across feature waves.
// Tests may unwrap freely (see `allow-unwrap-in-tests` in clippy.toml).
#![deny(clippy::unwrap_used)]

pub mod alphabet;
pub mod backend;
#[cfg(feature = "foma")]
pub mod backend_foma;
#[cfg(feature = "foma")]
mod backend_foma_sigma;
mod backend_ol;
pub mod backend_thfst;
pub mod compose_intersect_fst;
pub mod compose_intersect_lexicon;
pub mod compose_intersect_rule;
pub mod compose_intersect_rule_pair;
pub mod compose_intersect_utilities;
pub mod convert;
pub mod convert_ol_transducer;
pub mod convert_transducer_format;
pub mod convert_tropical_weight_transducer;
pub mod depth;
pub mod dhfst;
pub mod dhfst_acceptor;
pub mod dhfst_acceptor_lookup;
pub mod dhfst_acceptor_source;
pub mod dhfst_acceptor_writer;
pub mod dhfst_distance;
pub mod dhfst_header;
pub mod dhfst_source;
pub mod dhfst_tokeniser;
mod dhfst_tokeniser_rows;
pub mod dhfst_tokeniser_writer;
pub mod dhfst_writer;
pub mod diag;
pub mod error;
pub mod expand_equivalences;
pub mod file_resolver;
pub mod generate_model_forms;
pub mod guessify_fst;
pub mod harmonize_unknown_and_identity_symbols;
pub mod hfst_basic_transducer;
pub mod hfst_basic_transition;
pub mod hfst_data_types;
pub mod hfst_epsilon_handler;
pub mod hfst_extract_strings;
pub mod hfst_flag_diacritics;
pub mod hfst_input_stream;
pub mod hfst_lookup_flag_diacritics;
pub mod hfst_lookup_format;
pub mod hfst_ol_transducer;
pub mod hfst_output_stream;
pub mod hfst_print_dot;
pub mod hfst_print_pckimmo;
pub mod hfst_rules;
pub mod hfst_string_conversions;
pub mod hfst_strings2_fst_tokenizer;
pub mod hfst_symbol_defs;
pub mod hfst_tokenizer;
pub mod hfst_transducer;
pub mod hfst_tropical_transducer_transition_data;
pub mod hfst_xerox_rules;
pub mod io_utils;
pub mod lexc;
pub mod lookup_driver;
pub mod lookup_state;
pub mod ospell;
pub mod pair_test_driver;
pub mod pmatch;
pub mod pmatch_compiler;
pub mod pmatch_core;
pub mod pmatch_state;
pub mod pmatch_tokenize;
pub mod prediction;
pub mod string_manipulation;
pub mod string_utils;
pub mod substitute_driver;
pub mod thfst_io;
pub mod tools;
pub mod transducer;
pub mod tropical_weight_transducer;
pub mod twolc;
mod virtual_flag_frontends;
pub mod xfst_compiler;
pub mod xre;

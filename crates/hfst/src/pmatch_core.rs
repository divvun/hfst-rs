//! The load-fixed half of the pmatch runtime.
//!
//! The C++ `hfst_ol::PmatchContainer` was one object: the alphabet, the encoder,
//! the toplevel net and its RTNs sat on the same struct as the tapes, the
//! local-variable stacks, the capture bookkeeping and the line counter. Matching
//! therefore took the whole container exclusively, and a container big enough to
//! be worth sharing — a giellacg tokeniser runs to hundreds of megabytes of
//! tables — could only be used by a second thread by loading it again.
//!
//! [`PmatchCore`] is everything that stops changing once loading finishes. It is
//! handed out behind an [`Arc`](std::sync::Arc) and read by any number of
//! [`PmatchContainer`](crate::pmatch::PmatchContainer) run states at once; every
//! byte a match writes lives on the run state instead.
//!
//! Loading itself still mutates: an `@L.` symbol list is tokenized against the
//! alphabet it is being added to, and an initial-symbol list can admit symbols
//! the archive never declared. Those run against `&mut PmatchCore` before the
//! `Arc` exists, and grow the alphabet itself; a text a run reads is cut by the
//! run state, which keeps what the alphabet lacks to itself.
// [spec:hfst:req:lookup-run-state.pmatch-shared-core]

use std::collections::BTreeMap;

use bytes::{Buf, Bytes};
use tracing::warn;

use crate::dhfst_tokeniser::TokeniserNet;
use crate::hfst_data_types::Symbol;
use crate::hfst_flag_diacritics::FdState;
use crate::pmatch::archive::{Archive, Streamed};
use crate::pmatch::{
    OptimizedTables, PmatchAlphabet, PmatchContainer, PmatchTransducer, SpecialSymbol,
    nByte_grapheme, nByte_grapheme_bytes,
};
use crate::transducer::{Encoder, NO_SYMBOL_NUMBER, SymbolNumber, SymbolNumberVector};

/// The matching behaviour an archive declares in its header.
///
/// Written while the archive is read and then frozen into the core as the
/// defaults every run starts from; a run state keeps its own copy so the
/// `set_*` knobs on one run are invisible to another.
// [spec:hfst:def:pmatch.hfst-ol.pmatch-container]
#[derive(Clone, Copy)]
pub struct PmatchProperties {
    pub count_patterns: bool,
    pub delete_patterns: bool,
    pub extract_patterns: bool,
    pub locate_mode: bool,
    pub mark_patterns: bool,
    pub max_context_length: usize,
    pub max_recursion: usize,
    pub need_separators: bool,
    pub xerox_composition: bool,
    pub uncomposable: bool,
}

impl Default for PmatchProperties {
    fn default() -> Self {
        Self::new()
    }
}

impl PmatchProperties {
    // void set_properties(void)
    pub fn new() -> PmatchProperties {
        PmatchProperties {
            count_patterns: false,
            delete_patterns: false,
            extract_patterns: false,
            locate_mode: false,
            mark_patterns: true,
            max_context_length: 254,
            max_recursion: 5000,
            need_separators: true,
            xerox_composition: true,
            uncomposable: false,
        }
    }

    // [spec:hfst:def:pmatch.hfst-ol.pmatch-container.set-properties-fn]
    // [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.set-properties-fn]
    // void set_properties(std::map<std::string, std::string> &)
    pub fn set_from_map(&mut self, properties: &BTreeMap<String, String>) {
        for (first, second) in properties.iter() {
            if first == "count-patterns" {
                if second == "on" {
                    self.count_patterns = true;
                } else if second == "off" {
                    self.count_patterns = false;
                }
            } else if first == "delete-patterns" {
                if second == "on" {
                    self.delete_patterns = true;
                } else if second == "off" {
                    self.delete_patterns = false;
                }
            } else if first == "extract-patterns" {
                if second == "on" {
                    self.extract_patterns = true;
                } else if second == "off" {
                    self.extract_patterns = false;
                }
            } else if first == "locate-patterns" {
                if second == "on" {
                    self.locate_mode = true;
                } else if second == "off" {
                    self.locate_mode = false;
                }
            } else if first == "mark-patterns" {
                if second == "on" {
                    self.mark_patterns = true;
                } else if second == "off" {
                    self.mark_patterns = false;
                }
            } else if first == "max-context-length" {
                // std::stringstream converter(it->second); converter >> max_context_length;
                match second.trim().parse::<usize>() {
                    Ok(v) => {
                        self.max_context_length = v;
                        if self.max_context_length == 0 && second != "0" {
                            self.max_context_length = 254;
                        }
                    }
                    Err(_) => {
                        // failed extraction leaves value 0 (as a freshly default-
                        // initialized stringstream target would)
                        self.max_context_length = 0;
                        if second != "0" {
                            self.max_context_length = 254;
                        }
                    }
                }
            } else if first == "max-recursion" {
                match second.trim().parse::<usize>() {
                    Ok(v) => {
                        self.max_recursion = v;
                        if self.max_recursion == 0 && second != "0" {
                            self.max_recursion = 5000;
                        }
                    }
                    Err(_) => {
                        self.max_recursion = 0;
                        if second != "0" {
                            self.max_recursion = 5000;
                        }
                    }
                }
            } else if first == "need-separators" {
                if second == "on" {
                    self.need_separators = true;
                } else if second == "off" {
                    self.need_separators = false;
                }
            } else if first == "xerox-composition" {
                if second == "off" {
                    self.xerox_composition = false;
                } else if second == "on" {
                    self.xerox_composition = true;
                }
            }
        }
    }
}

/// Everything the pmatch runtime reads and never writes once an archive is
/// loaded: the alphabet with its RTNs, the encoder that tokenizes input, the
/// toplevel net, the uncomposer nets and the header-declared defaults.
///
/// Shared behind an `Arc` by every run state over this archive. Nothing here is
/// reachable through a `&mut` once the `Arc` exists, so concurrent matches
/// need no lock around the tables.
// [spec:hfst:req:lookup-run-state.pmatch-shared-core]
pub struct PmatchCore {
    pub(crate) alphabet: PmatchAlphabet,
    pub(crate) encoder: Option<Encoder>,
    pub(crate) orig_symbol_count: SymbolNumber,
    /// How many symbols the alphabet holds once loading is done, which is where
    /// a run state's out-of-alphabet overlay starts numbering.
    pub(crate) symbol_count: SymbolNumber,
    pub(crate) toplevel: Option<Box<PmatchTransducer>>,
    // C++ raw 'hfst_ol::Transducer *'; the two uncomposer nets read by
    // 'uncompose' via 'lookup_fd'. Owned box, optional.
    pub(crate) uncompose_left: Option<Box<crate::transducer::Transducer>>,
    pub(crate) uncompose_right: Option<Box<crate::transducer::Transducer>>,
    pub(crate) possible_first_symbols: Vec<bool>,
    pub(crate) props: PmatchProperties,
    /// The neutral flag-diacritic state this alphabet defines, built once at
    /// load. `FdState::new` deep-copies the flag table, so every run state and
    /// every RTN frame clones this instead — a refcount bump on the table.
    pub(crate) flag_state_proto: FdState<SymbolNumber>,
    /// Whether some arc reads each symbol, where the archive says.
    read_symbols: Option<Vec<bool>>,
}

impl Default for PmatchCore {
    fn default() -> Self {
        Self::new()
    }
}

impl PmatchCore {
    // PmatchContainer(void)
    pub fn new() -> PmatchCore {
        PmatchCore {
            alphabet: PmatchAlphabet::new(),
            encoder: None,
            orig_symbol_count: 0,
            symbol_count: 0,
            toplevel: None,
            uncompose_left: None,
            uncompose_right: None,
            possible_first_symbols: Vec::new(),
            props: PmatchProperties::new(),
            flag_state_proto: FdState::new_default(),
            read_symbols: None,
        }
    }

    /// Reads a pmatch archive from a stream, copying its tables out of it.
    // [spec:hfst:def:pmatch.hfst-ol.pmatch-container.pmatch-container-fn]
    // [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.pmatch-container-fn]
    pub fn from_stream(is: &mut dyn std::io::BufRead) -> crate::error::Result<PmatchCore> {
        PmatchCore::from_archive(&mut Streamed(is))
    }

    /// Reads a pmatch archive in place: its transition and index tables, nearly
    /// all of it, are looked up in `archive` for as long as the core lives, and
    /// only the alphabet and what is built from it take memory of their own.
    ///
    /// `archive` is whatever holds the bytes, such as a memory map, a
    /// `Vec<u8>` or an `Arc<[u8]>`. Every table entry is checked here, once, so
    /// loading reads the whole of a map, and what is read of it later has to be
    /// what was checked: a match over a file that has changed may panic.
    // [spec:hfst:req:table-residency.in-place]
    pub fn from_bytes<A: AsRef<[u8]> + Send + 'static>(
        archive: A,
    ) -> crate::error::Result<PmatchCore> {
        PmatchCore::from_archive(&mut Bytes::from_owner(archive).reader())
    }

    // explicit PmatchContainer(std::istream &) — reads a binary pmatch archive:
    // the TOP transducer followed by any UNCOMPOSE L/R nets and RTN sub-nets.
    fn from_archive(is: &mut dyn Archive) -> crate::error::Result<PmatchCore> {
        use crate::transducer::{TransducerAlphabet, TransducerHeader};
        if is.fill_buf().is_ok_and(crate::dhfst_header::has_magic) {
            let bytes = is
                .rest()
                .map_err(|e| crate::err!(Hfst, format!("the tokeniser cannot be read: {e}")))?;
            return PmatchCore::from_tokeniser(&bytes);
        }
        let mut c = PmatchCore::new();
        let mut properties = PmatchContainer::parse_hfst3_header(is)?;
        let transducer_name: String;
        if !properties.contains_key("name") {
            warn!("TOP not defined in archive, using first as TOP");
            transducer_name = "TOP".to_string();
        } else {
            transducer_name = properties["name"].clone();
            if transducer_name != "TOP" {
                warn!("TOP not defined in archive, using first as TOP");
            }
        }
        let _ = transducer_name;
        if !properties.contains_key("type") {
            warn!("type information missing from archive");
        } else if properties["type"] != "HFST_OLW" {
            warn!("archive type isn't weighted optimized-lookup according to header");
        }
        c.props.set_from_map(&properties);
        let header = TransducerHeader::read_from(is)?;
        c.read_alphabet(is, header.symbol_count())?;
        if properties.contains_key("initial-symbols") {
            let initial = properties["initial-symbols"].clone();
            c.collect_first_symbols(&initial);
        }
        let top = PmatchTransducer::new_from_archive(is, &header, &c.alphabet, "TOP".to_string())?;
        c.toplevel = Some(Box::new(top));
        // C++ loops 'while (inputstream.good())' reading further archive members,
        // breaking when parse_hfst3_header throws TransducerHeaderException. A
        // well-formed archive ends in a clean EOF right after the last member, so
        // peek for end-of-stream instead of catching the throw.
        loop {
            if is.fill_buf().map(|b| b.is_empty()).unwrap_or(true) {
                break;
            }
            properties = PmatchContainer::parse_hfst3_header(is)?;
            let transducer_name = properties.get("name").cloned().unwrap_or_default();
            if transducer_name.starts_with("UNCOMPOSE LEFT") {
                c.uncompose_left = Some(Box::new(crate::transducer::Transducer::read_from(is)?));
                c.props.uncomposable = true;
            } else if transducer_name.starts_with("UNCOMPOSE RIGHT") {
                c.uncompose_right = Some(Box::new(crate::transducer::Transducer::read_from(is)?));
                c.props.uncomposable = true;
            } else {
                let rtn_header = TransducerHeader::read_from(is)?;
                let _dummy = TransducerAlphabet::read_from(is, rtn_header.symbol_count(), true)?;
                let rtn = PmatchTransducer::new_from_archive(
                    is,
                    &rtn_header,
                    &c.alphabet,
                    transducer_name.clone(),
                )?;
                if !c.alphabet.has_rtn(&transducer_name) {
                    c.alphabet.add_rtn(Box::new(rtn), &transducer_name);
                }
                // else: C++ 'delete rtn' — Rust drops it here.
            }
        }
        Ok(c)
    }

    /// Reads the alphabet `is` holds next, and makes all that follows from it.
    fn read_alphabet(
        &mut self,
        is: &mut dyn std::io::BufRead,
        symbols: SymbolNumber,
    ) -> crate::error::Result<()> {
        self.alphabet = PmatchAlphabet::new_from_stream(is, symbols, self)?;
        // Every compiled pmatch TOP is wrapped in @PMATCH_ENTRY@/@PMATCH_EXIT@
        // (`add_pmatch_delimiters`); those markers are what delimits a match, so
        // an archive lacking them cannot report one however far the walk gets.
        // Their absence means the stream is some other optimized-lookup
        // transducer — a plain .hfstol analyser handed to `hfst tokenize`, say —
        // and naming that beats matching nothing.
        if self.alphabet.get_special(SpecialSymbol::entry) == NO_SYMBOL_NUMBER
            || self.alphabet.get_special(SpecialSymbol::exit) == NO_SYMBOL_NUMBER
        {
            crate::bail!(
                Hfst,
                "not a pmatch archive: the transducer's alphabet carries no @PMATCH_ENTRY@/@PMATCH_EXIT@ markers (an optimized-lookup transducer that was not compiled by hfst-pmatch2fst?)"
            );
        }
        self.orig_symbol_count = self.alphabet.get_orig_symbol_count();
        self.symbol_count = self.alphabet.get_orig_symbol_count();
        self.flag_state_proto = FdState::new(self.alphabet.get_fd_table());
        self.encoder = Some(Encoder::new(
            self.alphabet.get_symbol_table(),
            self.orig_symbol_count,
        ));
        Ok(())
    }

    // [spec:hfst:sem:dhfst.tokeniser-runtime]
    /// Reads a DHFST tokeniser: the same core as from the archive it was
    /// written from, but for where its nets find their arcs.
    fn from_tokeniser(bytes: &Bytes) -> crate::error::Result<PmatchCore> {
        let tokeniser = crate::dhfst_tokeniser::parse(bytes)?;
        let mut c = PmatchCore::new();
        let properties: BTreeMap<String, String> = tokeniser.properties.into_iter().collect();
        c.props.set_from_map(&properties);
        let mut names = tokeniser.symbols.join("\0");
        names.push('\0');
        let count = SymbolNumber::try_from(tokeniser.symbols.len())
            .expect("the reader refuses more symbols than there are numbers");
        c.read_alphabet(&mut names.as_bytes(), count)?;
        if let Some(initial) = properties.get("initial-symbols") {
            c.collect_first_symbols(initial);
        }
        for (k, (name, start)) in tokeniser.nets.into_iter().enumerate() {
            let name = if k == 0 { "TOP".to_string() } else { name };
            let net = TokeniserNet {
                tables: tokeniser.tables.clone(),
                start,
            };
            let net = PmatchTransducer::new_from_tokeniser(net, &c.alphabet, name.clone());
            if k == 0 {
                c.toplevel = Some(Box::new(net));
            } else if !c.alphabet.has_rtn(&name) {
                c.alphabet.add_rtn(Box::new(net), &name);
            }
        }
        let [left, right] = tokeniser.uncompose.map(|net| {
            net.map(|bytes| crate::transducer::Transducer::read_from(&mut bytes.reader()))
                .transpose()
        });
        c.uncompose_left = left?.map(Box::new);
        c.uncompose_right = right?.map(Box::new);
        c.props.uncomposable = c.uncompose_left.is_some() || c.uncompose_right.is_some();
        c.read_symbols = Some(tokeniser.read);
        Ok(c)
    }

    /// Every net, the top level first.
    pub(crate) fn nets(&self) -> impl Iterator<Item = &PmatchTransducer> {
        (self.toplevel.as_deref().into_iter())
            .chain(self.alphabet.rtns.iter().filter_map(|r| r.as_deref()))
    }

    // PmatchContainer(Transducer *t)
    pub fn from_transducer(
        toplevel: crate::transducer::Transducer,
    ) -> crate::error::Result<PmatchCore> {
        let mut c = PmatchCore::new();
        // TransducerHeader header = t->get_header();
        c.alphabet = PmatchAlphabet::new_from_alphabet(toplevel.get_alphabet(), &mut c);
        c.orig_symbol_count = c.alphabet.get_orig_symbol_count();
        c.symbol_count = c.alphabet.get_orig_symbol_count();
        c.flag_state_proto = FdState::new(c.alphabet.get_fd_table());
        c.encoder = Some(Encoder::new(
            c.alphabet.get_symbol_table(),
            c.orig_symbol_count,
        ));
        let top = PmatchTransducer::new_from_tables(
            toplevel.weighted_tables()?,
            &c.alphabet,
            "TOP".to_string(),
        );
        c.toplevel = Some(Box::new(top));
        Ok(c)
    }

    // [spec:hfst:def:pmatch.hfst-ol.pmatch-container.pmatch-container-fn]
    // [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.pmatch-container-fn]
    // explicit PmatchContainer(std::vector<hfst::HfstTransducer>)
    pub fn from_hfst_transducers(
        transducers: Vec<crate::hfst_transducer::HfstTransducer<crate::transducer::Transducer>>,
    ) -> crate::error::Result<PmatchCore> {
        if transducers.is_empty() {
            return Ok(PmatchCore::new());
        }
        if transducers.len() == 1 {
            // C++: convert transducers[0] to HFST_OLW (unless already), then
            // hfst_transducer_to_hfst_ol(top) to get the optimized-lookup backend,
            // and build the container from it (exactly from_transducer). The
            // pmatch runtime pins the weighted optimized-lookup instantiation
            // ([dec:hfst:monomorphic-backends]), so the runtime convert is a
            // static fact of the parameter type now.
            let top = &transducers[0];
            let backend = crate::transducer::Transducer::copy(&top.fst)?;
            let mut c = PmatchCore::from_transducer(backend)?;
            // C++ sets these from transducers[0]'s properties before building; the
            // build does not depend on them, so applying them afterwards is
            // equivalent.
            c.props.set_from_map(transducers[0].get_properties());
            Ok(c)
        } else {
            // This is the difficult case where we have to make sure multiple
            // optimized-lookup transducers are harmonized with each other.
            use crate::convert_transducer_format::ConversionFunctions;

            let mut c = PmatchCore::new();
            c.props.set_from_map(transducers[0].get_properties());

            // A dummy transducer with an alphabet with all the symbols
            // (TROPICAL_OPENFST_TYPE in C++; the tropical backend type here).
            let mut harmonizer: crate::hfst_transducer::HfstTransducer<hfst_openfst::StdVectorFst> =
                crate::hfst_transducer::HfstTransducer::new();
            // First we need to collect a unified alphabet from all the
            // transducers.
            let mut symbols_seen: std::collections::BTreeSet<Symbol> =
                std::collections::BTreeSet::new();
            // The TOP member: the last transducer named "TOP" (NULL == none).
            let mut top_index: Option<usize> = None;
            // We collect all the symbols and also locate the TOP member.
            for (i, transducer) in transducers.iter().enumerate() {
                let string_set = transducer.get_alphabet()?;
                for sym in string_set.iter() {
                    if !symbols_seen.contains(sym) {
                        let ht = crate::hfst_transducer::HfstTransducer::new_symbol(sym)?;
                        harmonizer.disjunct(&ht, true)?;
                        symbols_seen.insert(sym.clone());
                    }
                }
                if transducer.get_name() == "TOP" {
                    top_index = Some(i);
                }
            }
            let top_index = match top_index {
                Some(i) => i,
                None => {
                    warn!("TOP not defined in archive, using first as TOP");
                    0
                }
            };
            // Then we convert the harmonizer... (typed now: basic -> weighted
            // OL tables, the former convert(HFST_OLW_TYPE)).
            let harmonizer_net = harmonizer.to_basic()?;
            let harmonizer_ol_owned = ConversionFunctions::hfst_basic_transducer_to_hfst_ol(
                &harmonizer_net,
                true,
                "",
                None,
            )?;
            let harmonizer_ol = &harmonizer_ol_owned;

            // We take care of TOP first. Already OLW by type (the C++ convert
            // is static); go through an intermediate basic transducer, then
            // harmonize into OL.
            let top = transducers[top_index].clone();
            let intermediate_tmp =
                ConversionFunctions::hfst_transducer_to_hfst_basic_transducer(&top)?;
            let harmonized_tmp = ConversionFunctions::hfst_basic_transducer_to_hfst_ol(
                &intermediate_tmp,
                true,                // weighted
                "",                  // no special options
                Some(harmonizer_ol), // harmonize with this
            )?;
            // this will be the alphabet of the entire container
            c.alphabet = PmatchAlphabet::new_from_alphabet(harmonized_tmp.get_alphabet(), &mut c);
            c.orig_symbol_count = c.alphabet.get_orig_symbol_count();
            c.symbol_count = c.alphabet.get_orig_symbol_count();
            c.flag_state_proto = FdState::new(c.alphabet.get_fd_table());
            c.encoder = Some(Encoder::new(
                c.alphabet.get_symbol_table(),
                c.orig_symbol_count,
            ));
            let top_pt = PmatchTransducer::new_from_tables(
                harmonized_tmp.weighted_tables()?,
                &c.alphabet,
                "TOP".to_string(),
            );
            c.toplevel = Some(Box::new(top_pt));
            // Then we do the same for the other transducers except without
            // alphabets or encoders because those should be identical. Members
            // named "TOP" left a NULL slot in the C++ 'temporaries' vector and
            // are skipped here.
            for transducer in &transducers {
                if transducer.get_name() == "TOP" {
                    // there's a NULL where TOP should be
                    continue;
                }
                let temp = transducer.clone();
                let intermediate_tmp =
                    ConversionFunctions::hfst_transducer_to_hfst_basic_transducer(&temp)?;
                let harmonized_tmp = ConversionFunctions::hfst_basic_transducer_to_hfst_ol(
                    &intermediate_tmp,
                    true,
                    "",
                    Some(harmonizer_ol),
                )?;
                let name = transducer.get_name();
                let rtn = PmatchTransducer::new_from_tables(
                    harmonized_tmp.weighted_tables()?,
                    &c.alphabet,
                    name.clone(),
                );
                c.alphabet.add_rtn(Box::new(rtn), &name);
            }
            Ok(c)
        }
    }

    // [spec:hfst:def:pmatch.hfst-ol.pmatch-container.add-rtn-fn]
    // [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.add-rtn-fn]
    pub fn add_rtn(
        &mut self,
        rtn: &crate::transducer::Transducer,
        name: &str,
    ) -> crate::error::Result<()> {
        let pmatch_rtn = Box::new(PmatchTransducer::new_from_tables(
            rtn.weighted_tables()?,
            &self.alphabet,
            name.to_string(),
        ));
        if !self.alphabet.has_rtn(name) {
            self.alphabet.add_rtn(pmatch_rtn, name);
        } else {
            // C++ does 'delete rtn;' here (note: deletes the *argument*, not the
            // freshly-built pmatch_rtn — a faithful bug). We own neither; the
            // argument is borrowed and pmatch_rtn is simply dropped.
            drop(pmatch_rtn);
        }
        Ok(())
    }

    // [spec:hfst:def:pmatch.hfst-ol.pmatch-container.collect-first-symbols-fn]
    // [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.collect-first-symbols-fn]
    pub fn collect_first_symbols(&mut self, symbol_list: &str) {
        let first_symbols = self.symbol_vector_from_symbols(symbol_list);
        for &it in first_symbols.iter() {
            while it as usize >= self.possible_first_symbols.len() {
                self.possible_first_symbols.push(false);
            }
            self.possible_first_symbols[it as usize] = true;
        }
    }

    // [spec:hfst:def:pmatch.hfst-ol.pmatch-container.symbol-vector-from-symbols-fn+1]
    // [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.symbol-vector-from-symbols-fn+1]
    pub fn symbol_vector_from_symbols(&mut self, symbols: &str) -> SymbolNumberVector {
        let mut numbers = SymbolNumberVector::new();
        let mut rest = symbols;
        while !rest.is_empty() {
            let known = self.encoder().prefixes(rest).last();
            let (length, symbol) = known.unwrap_or_else(|| {
                let length = nByte_grapheme_bytes(rest.as_bytes()).max(1) as usize;
                (length, self.admit(&rest[..length]))
            });
            numbers.push(symbol);
            rest = &rest[length..];
        }
        numbers
    }

    /// Adds a symbol to the alphabet. The archive is still being read, so there
    /// is nothing to share yet and no run to keep it for.
    fn admit(&mut self, symbol: &str) -> SymbolNumber {
        self.alphabet.add_symbol_str(symbol);
        let number = self.symbol_count;
        self.encoder
            .as_mut()
            .expect("encoder is initialized during container load")
            .read_input_symbol(symbol, number as i32);
        self.symbol_count += 1;
        number
    }

    /// The symbols a text can start with, each with how many bytes of it the
    /// symbol spells, shortest first.
    // [spec:hfst:sem:pmatch-input.symbols]
    pub(crate) fn text_symbols(&self, text: &str) -> impl Iterator<Item = (usize, SymbolNumber)> {
        self.encoder().prefixes(text).filter(|&(_, symbol)| {
            PmatchAlphabet::is_printable(&self.alphabet.get_symbol_table()[symbol as usize])
        })
    }

    fn encoder(&self) -> &Encoder {
        self.encoder
            .as_ref()
            .expect("encoder is initialized during container load")
    }

    /// How many symbols the loaded alphabet names. Matching never moves this —
    /// a symbol a run has to invent goes in that run's overlay instead.
    // [spec:hfst:req:lookup-run-state.pmatch-shared-core]
    pub fn symbol_count(&self) -> SymbolNumber {
        self.symbol_count
    }

    // [spec:hfst:def:pmatch.hfst-ol.pmatch-container.not-possible-first-symbol-fn]
    // [spec:hfst:sem:pmatch.hfst-ol.pmatch-container.not-possible-first-symbol-fn]
    pub fn not_possible_first_symbol(&self, sym: SymbolNumber) -> bool {
        if self.possible_first_symbols.is_empty() {
            return false;
        }
        (sym as usize) >= self.possible_first_symbols.len()
            || !self.possible_first_symbols[sym as usize]
    }

    // Is this symbol a plain text symbol whose surface spans more than one
    // grapheme cluster (e.g. a multichar symbol like "dz")? Composed characters
    // — precomposed OR decomposed, each a single grapheme cluster — are not.
    // Epsilon / flag / `@...@` special symbols are not input text at all.
    fn is_multichar_text_symbol(&self, sym: SymbolNumber) -> bool {
        let Some(s) = self.alphabet.get_symbol_table().get(sym as usize) else {
            return false;
        };
        if s.is_empty() || crate::hfst_symbol_defs::is_epsilon(s) {
            return false;
        }
        // @...@ specials (flags, insertions, ENDTAG, IDENTITY/UNKNOWN, ...)
        // are never plain input text.
        if s.starts_with('@') && s.ends_with('@') {
            return false;
        }
        if self.alphabet.is_flag_diacritic(sym) {
            return false;
        }
        let first = nByte_grapheme(s);
        first > 0 && (first as usize) < s.len()
    }

    // [DIVERGENCE hfst/hfst#367] Can this network consume a multichar text
    // symbol from the input tape? Such symbols only match under longest-match
    // ('multichar') tokenization; single-codepoint tokenization segments one
    // grapheme at a time and never sees them, so `tokenise` would drop words
    // that `lookup` accepts. The tokeniser uses this to pick the default mode
    // when the user did not force `--tokenize-multichar`.
    //
    // The question is deliberately asked of the *transition* input sides, not of
    // the symbol table. A pmatch archive's symbol table is shared between both
    // tapes, so an Ins-ed analyser contributes its whole analysis vocabulary to
    // it — and a giellacg tokeniser's tag inventory contains space-prefixed
    // multichar symbols like " N" / " A" / " V". Judging by the symbol table
    // alone, every such archive looks multichar, longest-match tokenization then
    // glues the space onto the next word's initial, and the surrounding words
    // stop matching entirely. Only symbols some arc can actually read — directly
    // or as a member of a symbol list (`Lst`) an arc reads — are evidence that
    // longest-match segmentation is needed. Exclusionary lists (`Exc`) are not:
    // they are character-class constructs that match by exclusion.
    pub fn has_multichar_input_symbols(&self) -> bool {
        let table_len = self.alphabet.get_symbol_table().len();
        let multichar: Vec<bool> = (0..table_len)
            .map(|i| self.is_multichar_text_symbol(i as SymbolNumber))
            .collect();
        if !multichar.iter().any(|m| *m) {
            return false;
        }
        let readable_as_multichar = |sym: SymbolNumber| -> bool {
            let i = sym as usize;
            if i >= table_len {
                return false;
            }
            if multichar[i] {
                return true;
            }
            let list = self
                .alphabet
                .list2symbols
                .get(i)
                .copied()
                .unwrap_or(NO_SYMBOL_NUMBER);
            if list == NO_SYMBOL_NUMBER {
                return false;
            }
            self.alphabet
                .symbol_list_members
                .get(list as usize)
                .is_some_and(|members| {
                    members
                        .iter()
                        .any(|m| (*m as usize) < table_len && multichar[*m as usize])
                })
        };
        if let Some(read) = &self.read_symbols {
            return (0..read.len()).any(|s| read[s] && readable_as_multichar(s as SymbolNumber));
        }
        (self.nets().filter_map(PmatchTransducer::optimized))
            .flat_map(OptimizedTables::transitions)
            .any(|transition| readable_as_multichar(transition.get_input_symbol()))
    }
}

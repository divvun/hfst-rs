//! The eight bytes every DHFST file starts with: `DHFST`, a type byte, a
//! version byte and a reserved zero byte. Authored greenfield against
//! `docs/spec/port/back-ends/dhfst/dhfst.md`, after divvunspell's
//! `TransducerFormat::detect`. The type says what the file holds: the rest of
//! an error model, type 1, is [`crate::dhfst`], the rest of an acceptor,
//! type 2, is [`crate::dhfst_acceptor`], and the rest of a tokeniser, type 3,
//! is [`crate::dhfst_tokeniser`].

use crate::dhfst::{corrupt, u32_at, u64_at};

/// The first five bytes of a DHFST file.
// [spec:hfst:def:dhfst.header+3]
pub const MAGIC: &[u8; 5] = b"DHFST";
/// Bytes every DHFST file starts with: the magic, the type, the version and
/// a reserved byte.
pub const PREFIX_LEN: usize = 8;
/// Bytes before the section table of an acceptor or a tokeniser.
pub const HEADER_LEN: usize = 24;
/// Bytes per section table record.
pub const SECTION_ENTRY_LEN: usize = 24;
/// Header flag: weights are tropical `f32`.
pub const FLAG_TROPICAL: u32 = 1 << 0;

/// What a DHFST file holds, as byte 5 of its header says.
// [spec:hfst:def:dhfst.header+3]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DhfstType {
    /// An error model, type 1.
    ErrorModel,
    /// An acceptor, type 2.
    Acceptor,
    /// A tokeniser, type 3.
    Tokeniser,
}

impl DhfstType {
    /// The type a header's type byte names, or `None` for a reserved value.
    pub fn from_byte(byte: u8) -> Option<DhfstType> {
        match byte {
            1 => Some(DhfstType::ErrorModel),
            2 => Some(DhfstType::Acceptor),
            3 => Some(DhfstType::Tokeniser),
            _ => None,
        }
    }

    /// The header's type byte for this type.
    pub fn byte(self) -> u8 {
        match self {
            DhfstType::ErrorModel => 1,
            DhfstType::Acceptor => 2,
            DhfstType::Tokeniser => 3,
        }
    }

    /// The format version of this type that this reader reads and the
    /// writer writes.
    pub fn version(self) -> u8 {
        match self {
            DhfstType::ErrorModel | DhfstType::Acceptor | DhfstType::Tokeniser => 1,
        }
    }

    /// The type's name with its article, as in "an error model".
    pub fn with_article(self) -> &'static str {
        match self {
            DhfstType::ErrorModel => "an error model",
            DhfstType::Acceptor => "an acceptor",
            DhfstType::Tokeniser => "a tokeniser",
        }
    }

    /// The eight bytes every file of this type starts with.
    pub fn prefix(self) -> [u8; PREFIX_LEN] {
        let mut prefix = [0u8; PREFIX_LEN];
        prefix[..MAGIC.len()].copy_from_slice(MAGIC);
        prefix[5] = self.byte();
        prefix[6] = self.version();
        prefix
    }
}

impl std::fmt::Display for DhfstType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DhfstType::ErrorModel => "error model",
            DhfstType::Acceptor => "acceptor",
            DhfstType::Tokeniser => "tokeniser",
        })
    }
}

/// Whether `bytes` start the way a DHFST file does, whatever its type and
/// version.
// [spec:hfst:sem:dhfst.header+3]
pub fn has_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

/// The type a DHFST file's first eight bytes declare. A type this reader does
/// not know is refused by its number, and so is a version of a known type
/// other than the one it reads, and a reserved byte that is not zero.
// [spec:hfst:sem:dhfst.header+3]
pub fn read_type(b: &[u8]) -> crate::error::Result<DhfstType> {
    if !has_magic(b) {
        return Err(corrupt("it does not start with \"DHFST\""));
    }
    let Some(&[type_byte, version, reserved]) = b.get(MAGIC.len()..PREFIX_LEN) else {
        return Err(corrupt(
            "the header is truncated before its type and version",
        ));
    };
    let Some(kind) = DhfstType::from_byte(type_byte) else {
        return Err(corrupt(format!(
            "DHFST type {type_byte} is not a type this reader knows; \
             type 1 is an error model, type 2 an acceptor and type 3 a tokeniser"
        )));
    };
    if version != kind.version() {
        return Err(corrupt(format!(
            "DHFST {kind} version {version}; this reader reads version {}",
            kind.version()
        )));
    }
    if reserved != 0 {
        return Err(corrupt(format!(
            "header byte 7 is {reserved}; it is reserved and must be 0"
        )));
    }
    Ok(kind)
}

/// The refusal of a DHFST file of type `found` where `wanted` is needed.
pub fn wrong_type(found: DhfstType, wanted: DhfstType) -> crate::error::Error {
    crate::err!(
        Hfst,
        format!(
            "this DHFST file is {} (type {}); {} is type {}",
            found.with_article(),
            found.byte(),
            wanted.with_article(),
            wanted.byte()
        )
    )
}

/// A section's tag, where it starts and where it ends.
pub(crate) type Section = ([u8; 4], usize, usize);

/// The header and section table of a file of type `wanted`, an acceptor or a
/// tokeniser: its flags known and tropical, its reserved bytes zero, every
/// section at a multiple of 8 past the table and inside the file with zero
/// flags, no tag twice, and no critical tag missing from `known`.
// [spec:hfst:sem:dhfst.header+3]
pub(crate) fn parse_sections(
    b: &[u8],
    wanted: DhfstType,
    known: &[[u8; 4]],
) -> crate::error::Result<Vec<Section>> {
    let kind = read_type(b)?;
    if kind != wanted {
        return Err(wrong_type(kind, wanted));
    }
    if b.len() < HEADER_LEN {
        return Err(corrupt("the header is truncated"));
    }
    let flags = u32_at(b, 8);
    if u64_at(b, 16) != 0 {
        return Err(corrupt("reserved header fields are not zero"));
    }
    if flags & !FLAG_TROPICAL != 0 {
        return Err(corrupt(format!("unknown header flags {flags:#x}")));
    }
    if flags & FLAG_TROPICAL == 0 {
        return Err(corrupt("weights are not declared tropical f32"));
    }
    let n_sections = u32_at(b, 12) as usize;
    let table_end = n_sections
        .checked_mul(SECTION_ENTRY_LEN)
        .and_then(|n| n.checked_add(HEADER_LEN))
        .filter(|end| *end <= b.len())
        .ok_or_else(|| corrupt("the section table runs past the end of the file"))?;
    let mut sections: Vec<Section> = Vec::with_capacity(n_sections);
    for s in 0..n_sections {
        let at = HEADER_LEN + SECTION_ENTRY_LEN * s;
        let tag = [b[at], b[at + 1], b[at + 2], b[at + 3]];
        let name = String::from_utf8_lossy(&tag).into_owned();
        let end = u64_at(b, at + 8).checked_add(u64_at(b, at + 16));
        let (Ok(offset), Some(Ok(end))) =
            (usize::try_from(u64_at(b, at + 8)), end.map(usize::try_from))
        else {
            return Err(corrupt("a section extent overflows"));
        };
        if offset % 8 != 0 || offset < table_end || end > b.len() || u32_at(b, at + 4) != 0 {
            return Err(corrupt(format!(
                "section {name} at {offset}..{end} is misplaced in a {} byte file",
                b.len()
            )));
        }
        if sections.iter().any(|(t, _, _)| *t == tag) {
            return Err(corrupt(format!("section {name} appears twice")));
        }
        if tag[0].is_ascii_uppercase() && !known.contains(&tag) {
            return Err(corrupt(format!(
                "critical section {name} is not known to this reader"
            )));
        }
        sections.push((tag, offset, end));
    }
    Ok(sections)
}

/// A whole file of type `kind`, an acceptor or a tokeniser: the eight-byte
/// prefix, the header flags, the section table and the sections, each at a
/// multiple of 8.
// [spec:hfst:sem:dhfst.acceptor-layout]
pub(crate) fn assemble(kind: DhfstType, sections: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&kind.prefix());
    out.extend_from_slice(&FLAG_TROPICAL.to_le_bytes());
    out.extend_from_slice(&(sections.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    debug_assert_eq!(out.len(), HEADER_LEN);
    let table = out.len();
    out.resize(table + SECTION_ENTRY_LEN * sections.len(), 0);
    for (i, (section_tag, body)) in sections.iter().enumerate() {
        out.resize(out.len().next_multiple_of(8), 0);
        let at = table + SECTION_ENTRY_LEN * i;
        let offset = out.len() as u64;
        out[at..at + 4].copy_from_slice(section_tag);
        out[at + 8..at + 16].copy_from_slice(&offset.to_le_bytes());
        out[at + 16..at + 24].copy_from_slice(&(body.len() as u64).to_le_bytes());
        out.extend_from_slice(body);
    }
    out
}

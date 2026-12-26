//! What of an executable for Windows depends on its own name (D-3255), and
//! what on the hash of its PDB (D-3272).

use std::ops::Range;

use object::pe::{IMAGE_DEBUG_TYPE_CODEVIEW, IMAGE_DIRECTORY_ENTRY_DEBUG};
use object::read::pe::PeFile64;

/// The size of an entry of the debug directory, and its fields.
const ENTRY: usize = 28;
const TIME: usize = 4;
const KIND: usize = 12;
const SIZE: usize = 16;
const PLACE: usize = 24;
/// What the record with the id and the name of a PDB begins with.
const MARK: &[u8] = b"RSDS";

/// The places of the hashes in an executable that names a PDB.
struct Places {
    /// The time stamps of the header and of each entry of the debug directory.
    stamps: Vec<Range<usize>>,
    /// What names the PDB: `RSDS`, its id, its count of changes, and its name.
    pdb: Range<usize>,
}

impl Places {
    fn find(bytes: &[u8]) -> Result<Self, String> {
        let file: PeFile64<'_> = PeFile64::parse(bytes).map_err(|e| e.to_string())?;
        let header = file.dos_header().nt_headers_offset();
        let stamp = usize::try_from(header)
            .ok()
            .and_then(|header| header.checked_add(8))
            .and_then(word_range)
            .ok_or("the header is malformed")?;
        let (at, size) = file
            .data_directory(IMAGE_DIRECTORY_ENTRY_DEBUG)
            .ok_or("the executable has no debug directory")?
            .file_range(&file.section_table())
            .map_err(|e| e.to_string())?;
        let number = |word: u32| usize::try_from(word).map_err(|e| e.to_string());
        let (at, size) = (number(at)?, number(size)?);
        let mut stamps = vec![stamp];
        let mut names = Vec::new();
        for entry in (at..at.saturating_add(size)).step_by(ENTRY) {
            let field = |offset: usize| {
                let range = word_range(entry.checked_add(offset)?)?;
                let word = bytes.get(range.clone())?.first_chunk()?;
                Some((range, u32::from_le_bytes(*word)))
            };
            let cut_off = "the debug directory is cut off";
            stamps.push(field(TIME).ok_or(cut_off)?.0);
            if field(KIND).ok_or(cut_off)?.1 == IMAGE_DEBUG_TYPE_CODEVIEW.0 {
                let place = number(field(PLACE).ok_or(cut_off)?.1)?;
                let size = number(field(SIZE).ok_or(cut_off)?.1)?;
                names.push(place..place.saturating_add(size));
            }
        }
        match <[_; 1]>::try_from(names) {
            Ok([pdb]) => Ok(Self { stamps, pdb }),
            Err(names) => Err(format!("the executable names {} PDBs", names.len())),
        }
    }
}

/// The bytes of the executable `bytes` that differ under another name of the
/// same length: the name of its PDB with the PDB's id, and the time stamps
/// of the header and of the debug directory, which are hashes of the rest.
///
/// # Errors
///
/// An executable that is malformed or names no PDB.
pub fn name_dependent(bytes: &[u8]) -> Result<Vec<Range<usize>>, String> {
    let Places { mut stamps, pdb } = Places::find(bytes)?;
    stamps.push(pdb);
    Ok(stamps)
}

/// The executable `bytes` with what follows from its PDB's hash, `hash`, set
/// to 0 (D-3272): that hash in the first half of the PDB's id, and the time
/// stamps, one hash of the whole executable. Every other byte is as it was.
///
/// # Errors
///
/// An executable that is malformed, names no PDB or another one, or has a time
/// stamp of its own.
pub fn without_hashes(bytes: &[u8], hash: [u8; 8]) -> Result<Vec<u8>, String> {
    let Places { stamps, pdb } = Places::find(bytes)?;
    let mut out = bytes.to_vec();
    let mut stamp = None;
    for range in stamps {
        let word = out.get_mut(range).ok_or("a time stamp is cut off")?;
        if *stamp.get_or_insert_with(|| word.to_vec()) != *word {
            return Err("its time stamps are not one hash".to_owned());
        }
        word.fill(0);
    }
    let id = out
        .get_mut(pdb)
        .and_then(|record| record.split_at_mut_checked(MARK.len()))
        .and_then(|(mark, id)| {
            if *mark == *MARK {
                id.get_mut(..hash.len())
            } else {
                None
            }
        })
        .ok_or("what names its PDB is malformed")?;
    if *id != hash {
        return Err("it names another PDB than the one beside it".to_owned());
    }
    id.fill(0);
    Ok(out)
}

fn word_range(at: usize) -> Option<Range<usize>> {
    Some(at..at.checked_add(4)?)
}

/// Checks that `a` and `b`, one program under two names of one length,
/// differ only in what [`name_dependent`] names.
///
/// # Errors
///
/// Says where they differ besides, or that they do not differ at all.
pub fn same_but_for_the_name(a: &[u8], b: &[u8]) -> Result<(), String> {
    let allowed = name_dependent(a)?;
    if a.len() != b.len() || allowed != name_dependent(b)? {
        return Err("the parts of the executables have moved".to_owned());
    }
    if a == b {
        return Err("the name changed nothing".to_owned());
    }
    let elsewhere = a
        .iter()
        .zip(b)
        .enumerate()
        .find(|(at, (a, b))| a != b && !allowed.iter().any(|range| range.contains(at)));
    elsewhere.map_or(Ok(()), |(at, _)| {
        Err(format!(
            "byte {at} differs, and holds neither the PDB's name nor a hash"
        ))
    })
}

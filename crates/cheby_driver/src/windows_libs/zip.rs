//! A reader for the zip files that Microsoft's packages are: a `.nupkg` of
//! nuget.org and a `.vsix` of Visual Studio (D-3131).
//!
//! It reads the central directory and unpacks a stored or deflated entry,
//! which is all these packages use. A zip64 file, an encrypted entry and
//! another method are errors, and so is anything out of bounds. It only
//! ever sees bytes whose hash was checked first (D-3132).

use miniz_oxide::inflate::decompress_to_vec_with_limit;

/// The signature of the record that ends the file.
const END: [u8; 4] = *b"PK\x05\x06";
/// The signature of an entry of the central directory.
const CENTRAL: [u8; 4] = *b"PK\x01\x02";
/// The signature of the header before an entry's data.
const LOCAL: [u8; 4] = *b"PK\x03\x04";

/// The length of the end record without its comment, which is at most
/// `u16::MAX` bytes.
const END_LEN: usize = 22;
/// The length of a central entry without its names.
const CENTRAL_LEN: usize = 46;
/// The length of a local header without its names.
const LOCAL_LEN: usize = 30;

/// One file of an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry<'a> {
    /// Its path, as the archive writes it.
    pub path: String,
    /// Its length once unpacked.
    pub size: u64,
    archive: &'a [u8],
    encrypted: bool,
    method: u16,
    packed: usize,
    header: usize,
}

/// The entries of the zip file `archive`, in its order.
///
/// # Errors
///
/// What is wrong with a file that is no zip, or one this reader does not
/// take.
pub fn entries(archive: &[u8]) -> Result<Vec<Entry<'_>>, String> {
    let last = archive
        .len()
        .checked_sub(END_LEN)
        .ok_or("it is too short to be a zip file")?;
    let first = last.saturating_sub(usize::from(u16::MAX));
    let end = (first..=last)
        .rev()
        .find(|&at| field(archive, at) == Some(END))
        .ok_or("it is no zip file: its end record is missing")?;
    let count = short(archive, end, 10)?;
    let mut at = long(archive, end, 16)?;
    if count == u16::MAX || at == usize::try_from(u32::MAX).unwrap_or(usize::MAX) {
        return Err("it is a zip64 file".to_owned());
    }
    let mut out = Vec::new();
    for _ in 0..count {
        if field(archive, at) != Some(CENTRAL) {
            return Err(format!("its directory is damaged at byte {at}"));
        }
        let name_len = usize::from(short(archive, at, 28)?);
        let name = at.saturating_add(CENTRAL_LEN);
        let after = name.saturating_add(name_len);
        let path = archive.get(name..after).ok_or("its directory is cut off")?;
        out.push(Entry {
            path: String::from_utf8_lossy(path).into_owned(),
            size: u64::try_from(long(archive, at, 24)?).map_err(|e| e.to_string())?,
            archive,
            encrypted: short(archive, at, 8)? & 1 == 1,
            method: short(archive, at, 10)?,
            packed: long(archive, at, 20)?,
            header: long(archive, at, 42)?,
        });
        at = after
            .saturating_add(usize::from(short(archive, at, 30)?))
            .saturating_add(usize::from(short(archive, at, 32)?));
    }
    Ok(out)
}

impl Entry<'_> {
    /// The file's bytes.
    ///
    /// # Errors
    ///
    /// What is wrong with the entry.
    pub fn read(&self) -> Result<Vec<u8>, String> {
        let bad = |what: &str| format!("`{}` {what}", self.path);
        if self.encrypted {
            return Err(bad("is encrypted"));
        }
        if field(self.archive, self.header) != Some(LOCAL) {
            return Err(bad("has no header"));
        }
        let start = self
            .header
            .saturating_add(LOCAL_LEN)
            .saturating_add(usize::from(short(self.archive, self.header, 26)?))
            .saturating_add(usize::from(short(self.archive, self.header, 28)?));
        let packed = self
            .archive
            .get(start..start.saturating_add(self.packed))
            .ok_or_else(|| bad("is cut off"))?;
        let size = usize::try_from(self.size).map_err(|e| bad(&e.to_string()))?;
        let bytes = match self.method {
            0 => packed.to_vec(),
            8 => decompress_to_vec_with_limit(packed, size)
                .map_err(|e| bad(&format!("does not unpack: {e}")))?,
            other => return Err(bad(&format!("uses the compression method {other}"))),
        };
        if bytes.len() == size {
            Ok(bytes)
        } else {
            Err(bad("has another length than the directory says"))
        }
    }
}

/// The `N` bytes at `at`.
fn field<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..)?.first_chunk().copied()
}

/// The two-byte number `offset` bytes into the record at `at`.
fn short(bytes: &[u8], at: usize, offset: usize) -> Result<u16, String> {
    field(bytes, at.saturating_add(offset))
        .map(u16::from_le_bytes)
        .ok_or_else(|| "it is cut off".to_owned())
}

/// The four-byte number `offset` bytes into the record at `at`.
fn long(bytes: &[u8], at: usize, offset: usize) -> Result<usize, String> {
    let number = field(bytes, at.saturating_add(offset))
        .map(u32::from_le_bytes)
        .ok_or("it is cut off")?;
    usize::try_from(number).map_err(|e| e.to_string())
}

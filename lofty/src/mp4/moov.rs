use super::atom_info::{ATOM_HEADER_LEN, AtomIdent, AtomInfo};
use super::ilst::Ilst;
use super::ilst::read::parse_ilst;
use super::read::{AtomReader, meta_is_full, skip_atom};
use crate::config::{ParseOptions, ParsingMode};
use crate::error::TagParseError;
use crate::mp4::error::Mp4ParseError;
use crate::mp4::ilst::error::IlstParseError;

use std::io::{Read, Seek, SeekFrom};

pub(crate) struct Moov {
	// Represents the moov.mvhd atom
	pub(crate) mvhd: Option<AtomInfo>,
	pub(crate) traks: Vec<Trak>,
	// Represents a parsed moov.udta.meta.ilst
	pub(crate) ilst: Option<Ilst>,
}

impl Moov {
	pub(super) fn find<R>(reader: &mut AtomReader<R>) -> Result<AtomInfo, Mp4ParseError>
	where
		R: Read + Seek,
	{
		let mut moov = None;

		while let Ok(Some(atom)) = reader.next() {
			if atom.ident == AtomIdent::Fourcc(*b"moov") {
				moov = Some(atom);
				break;
			}

			skip_atom(reader, atom.extended, atom.len)?;
		}

		moov.ok_or_else(Mp4ParseError::missing_moov)
	}

	pub(super) fn parse<R>(
		reader: &mut AtomReader<R>,
		parse_options: ParseOptions,
	) -> Result<Self, Mp4ParseError>
	where
		R: Read + Seek,
	{
		let mut mvhd = None;
		let mut traks = Vec::new();
		let mut ilst = None;

		while let Ok(Some(atom)) = reader.next() {
			if let AtomIdent::Fourcc(fourcc) = atom.ident {
				match &fourcc {
					b"mvhd" if parse_options.read_properties => {
						skip_atom(reader, atom.extended, atom.len)?;
						mvhd = Some(atom);
					},
					b"trak" if parse_options.read_properties => {
						if let Some(trak) =
							Trak::parse(reader, atom.data_len(), parse_options.parsing_mode)?
						{
							traks.push(trak);
						}
					},
					b"udta" if parse_options.read_tags => {
						let ilst_parsed = ilst_from_udta(reader, parse_options, atom.data_len())
							.map_err(TagParseError::from)?;
						if let Some(ilst_parsed) = ilst_parsed {
							let Some(mut existing_ilst) = ilst else {
								ilst = Some(ilst_parsed);
								continue;
							};

							log::warn!("Multiple `ilst` atoms found, combining them");
							for atom in ilst_parsed.atoms {
								existing_ilst.insert(atom);
							}

							ilst = Some(existing_ilst);
						}
					},
					_ => skip_atom(reader, atom.extended, atom.len)?,
				}

				continue;
			}

			skip_atom(reader, atom.extended, atom.len)?
		}

		Ok(Self { mvhd, traks, ilst })
	}
}

pub(crate) struct Trak {
	// Represents the trak.mdia atom
	pub(crate) mdia: AtomInfo,
	// Represents the trak.edts atom
	pub(crate) edts: Option<AtomInfo>,
}

impl Trak {
	/// Reads the children of a `trak` atom of `len` bytes, leaving the reader at its end
	fn parse<R>(
		reader: &mut AtomReader<R>,
		len: u64,
		parse_mode: ParsingMode,
	) -> Result<Option<Self>, Mp4ParseError>
	where
		R: Read + Seek,
	{
		let mut mdia = None;
		let mut edts = None;

		let mut remaining = len;
		while remaining >= ATOM_HEADER_LEN {
			let Some(atom) = AtomInfo::read(reader, remaining, parse_mode)? else {
				return Ok(mdia.map(|mdia| Self { mdia, edts }));
			};

			remaining = remaining.saturating_sub(atom.len);
			skip_atom(reader, atom.extended, atom.len)?;
			match atom.ident {
				AtomIdent::Fourcc(ref fourcc) if fourcc == b"mdia" => mdia = Some(atom),
				AtomIdent::Fourcc(ref fourcc) if fourcc == b"edts" => edts = Some(atom),
				_ => {},
			}
		}

		// Skip any trailing bytes too short to be an atom
		reader.seek(SeekFrom::Current(remaining as i64))?;

		Ok(mdia.map(|mdia| Self { mdia, edts }))
	}
}

fn ilst_from_udta<R>(
	reader: &mut AtomReader<R>,
	parse_options: ParseOptions,
	len: u64,
) -> Result<Option<Ilst>, IlstParseError>
where
	R: Read + Seek,
{
	let mut read = 8;
	let mut found_meta = false;
	let mut meta_atom_size = 0;

	while read < len {
		let Some(atom) = reader.next()? else {
			break;
		};

		if atom.ident == AtomIdent::Fourcc(*b"meta") {
			found_meta = true;
			meta_atom_size = atom.len;
			break;
		}

		read += atom.len;
		skip_atom(reader, atom.extended, atom.len)?;
	}

	if !found_meta {
		return Ok(None);
	}

	// It's possible for the `meta` atom to be non-full,
	// so we have to check for that case
	let full_meta_atom = meta_is_full(reader)?;

	if full_meta_atom {
		read = 12;
	} else {
		read = 8;
	}

	let mut found_ilst = false;
	let mut ilst_atom_size = 0;

	while read < meta_atom_size {
		let Some(atom) = reader.next()? else {
			break;
		};

		if atom.ident == AtomIdent::Fourcc(*b"ilst") {
			found_ilst = true;
			ilst_atom_size = atom.data_len();
			break;
		}

		read += atom.len;
		skip_atom(reader, atom.extended, atom.len)?;
	}

	if found_ilst {
		return parse_ilst(reader, parse_options, ilst_atom_size).map(Some);
	}

	Ok(None)
}

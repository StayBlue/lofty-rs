use super::read::{HEADER_PACKET_COUNT, STREAMINFO_BLOCK_HEADER, checksum_matches, read_headers};
use crate::config::WriteOptions;
use crate::error::{FileEncodingError, FileParseError, SizeMismatchError};
use crate::file::FileType;
use crate::flac::block::{BLOCK_ID_PICTURE, BLOCK_ID_VORBIS_COMMENTS, Block};
use crate::io::{Truncate, VerifiedFile};
use crate::macros::try_vec;
use crate::ogg::tag::VorbisCommentsRef;
use crate::ogg::tag::write::write_page;
use crate::picture::{Picture, PictureInformation};
use crate::util::io::FileLike;

use std::borrow::Cow;
use std::io::{Cursor, Read, Seek, Write};

use byteorder::{LittleEndian, ReadBytesExt};
use ogg_pager::{CONTAINS_FIRST_PAGE_OF_BITSTREAM, Page};

/// Replace the `VORBIS_COMMENT` and `PICTURE` blocks of an Ogg FLAC stream
///
/// The new `VORBIS_COMMENT` block is always written, as the first header packet after the
/// mapping packet. Every other metadata block is kept as it is.
pub(crate) fn write_to<'a, F, II, IP>(
	file: VerifiedFile<'_, F>,
	tag: &mut VorbisCommentsRef<'a, II, IP>,
	write_options: WriteOptions,
) -> Result<(), FileEncodingError>
where
	F: FileLike,
	II: Iterator<Item = (&'a str, &'a str)>,
	IP: Iterator<Item = (&'a Picture, PictureInformation)>,
{
	write_inner(file, tag, write_options).map_err(|e| e.with_format(FileType::OggFlac))
}

fn write_inner<'a, F, II, IP>(
	file: VerifiedFile<'_, F>,
	tag: &mut VorbisCommentsRef<'a, II, IP>,
	_write_options: WriteOptions,
) -> Result<(), FileEncodingError>
where
	F: FileLike,
	II: Iterator<Item = (&'a str, &'a str)>,
	IP: Iterator<Item = (&'a Picture, PictureInformation)>,
{
	let mut file = file.into_inner();

	// Every page is read and checked before the file is truncated, so a page that is damaged or
	// missing fails the write rather than being lost, or rewritten as if it were whole
	let mut file_content = Vec::new();
	file.read_to_end(&mut file_content)?;

	let mut pages = Vec::new();
	let mut reader = Cursor::new(&file_content[..]);
	while reader.position() < file_content.len() as u64 {
		pages.push(Page::read(&mut reader).map_err(FileParseError::from)?);
	}

	let (stream_serial, first_sequence_number) = match pages.first() {
		Some(page) => (page.header().stream_serial, page.header().sequence_number),
		None => return Err(FileParseError::message(None, "file contains no pages").into()),
	};
	for (idx, page) in pages.iter().enumerate() {
		let header = page.header();
		// Sequence numbers count each logical stream's pages apart, which renumbering the pages
		// in file order would break
		if header.stream_serial != stream_serial {
			return Err(FileParseError::message(
				None,
				"writing to multiplexed or chained streams is not supported",
			)
			.into());
		}

		if header.sequence_number != first_sequence_number.wrapping_add(idx as u32) {
			return Err(FileParseError::message(None, "stream is missing pages").into());
		}

		if !checksum_matches(page) {
			return Err(FileParseError::message(None, "page has an invalid checksum").into());
		}
	}

	let mut reader = Cursor::new(&file_content[..]);
	let headers = read_headers(&mut reader)?;
	let audio_start = reader.position();
	let remaining_pages = pages
		.into_iter()
		.filter(|page| page.header().start >= audio_start);

	let mut kept_blocks = Vec::new();
	for packet in &headers.blocks {
		let block =
			Block::read(&mut Cursor::new(packet), |_| true).map_err(FileParseError::from)?;

		match block.ty {
			// Retain the original vendor string
			BLOCK_ID_VORBIS_COMMENTS => tag.vendor = read_vendor(&block.content)?,
			BLOCK_ID_PICTURE => {},
			_ => kept_blocks.push(block),
		}
	}

	let mut blocks = vec![Block::new_comments(&tag.vendor, &mut tag.items)?];
	for (picture, info) in &mut tag.pictures {
		blocks.push(Block::new_picture(picture, info)?);
	}
	blocks.append(&mut kept_blocks);

	for block in &mut blocks {
		block.last = false;
	}
	if let Some(block) = blocks.last_mut() {
		block.last = true;
	}

	let mut mapping_packet = headers.mapping_packet().to_vec();
	// A count too large to give is written as 0, unknown
	let count = u16::try_from(blocks.len()).unwrap_or(0);
	mapping_packet[HEADER_PACKET_COUNT].copy_from_slice(&count.to_be_bytes());
	// Blocks always follow STREAMINFO
	mapping_packet[STREAMINFO_BLOCK_HEADER] &= 0x7F;

	let mut packets = vec![mapping_packet];
	for block in blocks {
		let mut packet = Vec::new();
		block.write_to(&mut packet)?;
		packets.push(packet);
	}

	let pages = ogg_pager::paginate(
		packets.iter().map(Vec::as_slice),
		stream_serial,
		0,
		CONTAINS_FIRST_PAGE_OF_BITSTREAM,
	)
	.map_err(FileParseError::from)?;

	file.rewind()?;
	file.truncate(0)?;

	let mut pages_written = 0;
	for mut page in pages {
		page.gen_crc();
		file.write_all(&page.as_bytes())?;
		pages_written += 1;
	}

	for page in headers.remainder_page.into_iter().chain(remaining_pages) {
		write_page(&mut file, page, pages_written)?;
		pages_written += 1;
	}

	log::trace!("wrote {pages_written} pages");

	Ok(())
}

fn read_vendor(comments: &[u8]) -> Result<Cow<'static, str>, FileEncodingError> {
	let reader = &mut &comments[..];

	let vendor_len = reader.read_u32::<LittleEndian>()?;
	if vendor_len as usize > reader.len() {
		return Err(SizeMismatchError.into());
	}

	let mut vendor_raw = try_vec![0; vendor_len as usize]?;
	reader.read_exact(&mut vendor_raw)?;

	match String::from_utf8(vendor_raw) {
		Ok(vendor) => Ok(Cow::Owned(vendor)),
		Err(_) => {
			log::warn!("Ogg FLAC vendor string is not valid UTF-8, not re-using");
			Ok(Cow::Borrowed(""))
		},
	}
}

use super::OggFlacFile;
use super::properties;
use crate::config::ParseOptions;
use crate::error::FileParseError;
use crate::file::FileType;
use crate::flac::FlacProperties;
use crate::flac::block::{BLOCK_ID_STREAMINFO, Block};
use crate::flac::read::{read_block_content, read_metadata_block};
use crate::ogg::constants::OGG_FLAC_HEAD;
use crate::ogg::verify_signature;

use std::io::{Cursor, Read, Seek};

use ogg_pager::{CONTAINS_FIRST_PAGE_OF_BITSTREAM, PAGE_HEADER_SIZE, Page};

/// The header type flag of a page whose first packet continues from the page before
const CONTINUED_PACKET: u8 = 0x01;

// Signature (5)
// Mapping version (2)
// Header packet count (2)
// "fLaC" (4)
// STREAMINFO block header (4)
// STREAMINFO block (34)
pub(super) const MAPPING_PACKET_SIZE: usize = 51;
pub(super) const HEADER_PACKET_COUNT: core::ops::Range<usize> = 7..9;
pub(super) const STREAMINFO_BLOCK_HEADER: usize = 13;
const STREAMINFO: core::ops::Range<usize> = 17..MAPPING_PACKET_SIZE;

/// The header packets of an Ogg FLAC stream
pub(super) struct Headers {
	/// The first page, holding the mapping packet alone
	pub(super) first_page: Page,
	/// One metadata block per packet
	pub(super) blocks: Vec<Vec<u8>>,
	/// The rest of the page holding the last metadata block, when audio packets follow it there
	pub(super) remainder_page: Option<Page>,
	/// Where the page holding the last metadata block starts
	pub(super) last_page_start: u64,
}

impl Headers {
	pub(super) fn mapping_packet(&self) -> &[u8] {
		self.first_page.content()
	}

	pub(super) fn stream_info(&self) -> &[u8] {
		&self.mapping_packet()[STREAMINFO]
	}

	pub(super) fn stream_serial(&self) -> u32 {
		self.first_page.header().stream_serial
	}
}

/// Read the header packets of an Ogg FLAC stream, leaving the reader past the page holding the
/// last of them
pub(super) fn read_headers<R>(data: &mut R) -> Result<Headers, FileParseError>
where
	R: Read + Seek,
{
	// The mapping packet must not share its page with any other packet
	let first_page = Page::read(data)?;
	let mapping_packet = first_page.content();

	verify_signature(mapping_packet, OGG_FLAC_HEAD)?;

	if mapping_packet.len() < MAPPING_PACKET_SIZE {
		return Err(FileParseError::message(
			Some(FileType::OggFlac),
			"mapping packet too small",
		));
	}

	if mapping_packet[5] != 1 {
		return Err(FileParseError::message(
			Some(FileType::OggFlac),
			"unsupported mapping version",
		));
	}

	if &mapping_packet[9..STREAMINFO_BLOCK_HEADER] != b"fLaC" {
		return Err(FileParseError::message(
			Some(FileType::OggFlac),
			"mapping packet missing \"fLaC\" stream marker",
		));
	}

	let stream_info_header = mapping_packet[STREAMINFO_BLOCK_HEADER];
	if stream_info_header & 0x7F != BLOCK_ID_STREAMINFO {
		return Err(FileParseError::message(
			Some(FileType::OggFlac),
			"mapping packet missing STREAMINFO block",
		));
	}

	let stream_info_size = u32::from_be_bytes([
		0,
		mapping_packet[STREAMINFO_BLOCK_HEADER + 1],
		mapping_packet[STREAMINFO_BLOCK_HEADER + 2],
		mapping_packet[STREAMINFO_BLOCK_HEADER + 3],
	]);
	if stream_info_size as usize != STREAMINFO.len() {
		return Err(FileParseError::message(
			Some(FileType::OggFlac),
			"STREAMINFO block has an invalid size",
		));
	}

	let count = u16::from_be_bytes([
		mapping_packet[HEADER_PACKET_COUNT.start],
		mapping_packet[HEADER_PACKET_COUNT.start + 1],
	]);

	let first_page_start = first_page.header().start;
	let mut headers = Headers {
		first_page,
		blocks: Vec::new(),
		remainder_page: None,
		last_page_start: first_page_start,
	};

	// STREAMINFO flagged as the last metadata block leaves no header packets to read
	if stream_info_header & 0x80 == 0 {
		read_blocks(data, &mut headers, count)?;
	}

	Ok(headers)
}

/// Read the stream's header packets after the mapping packet: `count` of them, or, where the
/// count is 0 (unknown), up to the metadata block flagged as the last
fn read_blocks<R>(data: &mut R, headers: &mut Headers, count: u16) -> Result<(), FileParseError>
where
	R: Read + Seek,
{
	let stream_serial = headers.stream_serial();
	let mut packet = Vec::new();
	loop {
		let page = Page::read(data)?;
		if page.header().stream_serial != stream_serial {
			continue;
		}
		headers.last_page_start = page.header().start;

		let segments = segment_table(&page);
		let mut offset = 0;
		for (idx, &segment) in segments.iter().enumerate() {
			let end = offset + usize::from(segment);
			packet.extend_from_slice(&page.content()[offset..end]);
			offset = end;

			// A segment of 255 bytes continues the packet
			if segment == 255 {
				continue;
			}

			let last_block = packet.first().is_some_and(|header| header & 0x80 != 0);
			headers.blocks.push(core::mem::take(&mut packet));

			let done = match count {
				0 => last_block,
				count => headers.blocks.len() == usize::from(count),
			};
			if !done {
				continue;
			}

			let remaining_segments = &segments[idx + 1..];
			if !remaining_segments.is_empty() {
				headers.remainder_page = Some(remainder_page(
					&page,
					remaining_segments,
					&page.content()[offset..],
				)?);
			}

			return Ok(());
		}
	}
}

/// Whether the checksum stored in `page` is the one its contents give
pub(super) fn checksum_matches(page: &Page) -> bool {
	const CHECKSUM: core::ops::Range<usize> = 22..26;

	let mut bytes = page.as_bytes();
	bytes[CHECKSUM].fill(0);
	ogg_pager::crc32(&bytes) == page.header().checksum()
}

/// The segment table of `page`
fn segment_table(page: &Page) -> Vec<u8> {
	let bytes = page.as_bytes();
	let count = usize::from(bytes[PAGE_HEADER_SIZE - 1]);
	bytes[PAGE_HEADER_SIZE..PAGE_HEADER_SIZE + count].to_vec()
}

/// A page holding the `segments` and `content` of `page` left after the header packets
///
/// Its sequence number and checksum are rewritten when it is written.
fn remainder_page(page: &Page, segments: &[u8], content: &[u8]) -> Result<Page, FileParseError> {
	let header = page.header();
	// A granule position of -1 marks a page on which no packet ends
	let abgp = if segments.iter().any(|&segment| segment < 255) {
		header.abgp
	} else {
		u64::MAX
	};

	let mut bytes = Vec::with_capacity(PAGE_HEADER_SIZE + segments.len() + content.len());
	bytes.extend(b"OggS");
	bytes.push(0);
	bytes.push(header.header_type_flag() & !(CONTINUED_PACKET | CONTAINS_FIRST_PAGE_OF_BITSTREAM));
	bytes.extend(abgp.to_le_bytes());
	bytes.extend(header.stream_serial.to_le_bytes());
	bytes.extend(header.sequence_number.to_le_bytes());
	bytes.extend(0_u32.to_le_bytes());
	bytes.push(segments.len() as u8);
	bytes.extend(segments);
	bytes.extend(content);

	Ok(Page::read(&mut Cursor::new(bytes))?)
}

pub(super) fn read_from<R>(
	data: &mut R,
	parse_options: ParseOptions,
) -> Result<OggFlacFile, FileParseError>
where
	R: Read + Seek,
{
	read_inner(data, parse_options).map_err(|e| e.with_format(FileType::OggFlac))
}

fn read_inner<R>(data: &mut R, parse_options: ParseOptions) -> Result<OggFlacFile, FileParseError>
where
	R: Read + Seek,
{
	let headers = read_headers(data)?;

	let mut vorbis_comments_tag = None;
	let mut pictures = Vec::new();
	// Pictures are read into the tag, which isn't read at all without tags
	let blocks = if parse_options.read_tags {
		headers.blocks.as_slice()
	} else {
		&[]
	};
	for packet in blocks {
		let block = Block::read(&mut Cursor::new(packet), |block_type| {
			read_block_content(block_type, parse_options)
		})?;

		read_metadata_block(
			&block,
			parse_options,
			&mut vorbis_comments_tag,
			&mut pictures,
		)?;
	}

	let mut vorbis_comments_tag = vorbis_comments_tag.unwrap_or_default();
	vorbis_comments_tag.pictures.append(&mut pictures);

	let properties = if parse_options.read_properties {
		properties::read_properties(data, &headers)?
	} else {
		FlacProperties::default()
	};

	Ok(OggFlacFile {
		vorbis_comments_tag,
		properties,
	})
}

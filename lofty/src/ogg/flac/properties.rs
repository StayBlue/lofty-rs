use super::read::{Headers, checksum_matches};
use crate::error::FileParseError;
use crate::flac::FlacProperties;
use crate::io::{RevSearchEnd, RevSearchStart};
use crate::util::io::ReadFindExt;
use crate::util::math::RoundedDivision;

use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::time::Duration;

use ogg_pager::{MAX_CONTENT_SIZE, Page, PageError};

pub(super) fn read_properties<R>(
	data: &mut R,
	headers: &Headers,
) -> Result<FlacProperties, FileParseError>
where
	R: Read + Seek,
{
	// The STREAMINFO block gives the stream's length too, which encoders writing a live stream
	// may leave unknown. Like the other OGG formats, the length is taken from the granule
	// positions where they give one.
	let mut properties =
		crate::flac::properties::read_properties(&mut headers.stream_info(), 0, 0)?;

	let last_abgp = find_last_abgp(data, headers.stream_serial(), headers.last_page_start);
	let file_length = data.seek(SeekFrom::End(0))?;

	if let Ok(Some(last_page_abgp)) = last_abgp {
		let first_page_abgp = headers.first_page.header().abgp;

		let total_samples = u128::from(last_page_abgp.saturating_sub(first_page_abgp));
		if properties.sample_rate > 0 && total_samples > 0 {
			let length = (total_samples * 1000).div_round(u128::from(properties.sample_rate));
			properties.duration = Duration::from_millis(length as u64);
		} else {
			log::warn!("Ogg FLAC: Unable to calculate length from the granule positions");
		}
	}

	let length = properties.duration.as_millis() as u64;
	if length > 0 {
		let header_size =
			headers.mapping_packet().len() + headers.blocks.iter().map(Vec::len).sum::<usize>();
		let stream_length = file_length.saturating_sub(header_size as u64);

		properties.overall_bitrate = (file_length.saturating_mul(8) / length) as u32;
		properties.audio_bitrate = (stream_length.saturating_mul(8) / length) as u32;
	}

	Ok(properties)
}

/// Find the granule position of the last page of the logical stream `stream_serial` on which a
/// packet ends, searching back to `search_start`, where the page holding its last header packet
/// starts, which may hold audio packets too
///
/// Pages of other logical streams, multiplexed with it or chained after it, are passed over, as
/// are pages on which no packet ends, whose granule position is -1, and anything that reads as a
/// page but fails its checksum, such as a page header's pattern in another page's data.
fn find_last_abgp<R>(
	data: &mut R,
	stream_serial: u32,
	search_start: u64,
) -> Result<Option<u64>, FileParseError>
where
	R: Read + Seek,
{
	const PATTERN: &[u8] = b"OggS";
	const BUFFER_SIZE: u64 = (MAX_CONTENT_SIZE / 4) as u64;

	if !data.rfind(PATTERN).buffer_size(BUFFER_SIZE).search()? {
		return Ok(None);
	}

	loop {
		let current_pos = data.stream_position()?;

		match Page::read(data) {
			Ok(page)
				if page.header().stream_serial == stream_serial
					&& page.header().abgp != u64::MAX
					&& checksum_matches(&page) =>
			{
				return Ok(Some(page.header().abgp));
			},
			// A false positive may claim more data than the file holds, which reads as the end
			Err(PageError::Io(err)) if err.kind() != ErrorKind::UnexpectedEof => {
				return Err(PageError::Io(err).into());
			},
			// Another stream's page, a page on which no packet ends, or a false positive, which
			// may fail to read
			_ => {
				data.seek(SeekFrom::Start(current_pos))?;

				if !data
					.rfind(PATTERN)
					.buffer_size(BUFFER_SIZE)
					.start_pos(RevSearchStart::FromCurrent)
					.end_pos(RevSearchEnd::Pos(search_start))
					.search()?
				{
					return Ok(None);
				}
			},
		}
	}
}

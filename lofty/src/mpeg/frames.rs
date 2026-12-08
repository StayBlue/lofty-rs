//! Reading frame headers throughout a stream, without seeking to each frame

use super::header::{Header, verify_frame_sync};

use std::io::{self, Read, Seek, SeekFrom};

/// Parses the frame headers of a stream
pub(crate) trait FrameParser {
	type Header;

	/// The number of bytes needed to parse a header
	const HEADER_LEN: usize;

	/// Parses the header at the start of `bytes`, if it's a valid frame header
	fn parse(&self, bytes: &[u8]) -> Option<Self::Header>;

	/// The length of the frame, including its header
	fn frame_len(header: &Self::Header) -> u64;

	/// Whether `next` can directly follow `header` in the same stream
	fn is_continuation(header: &Self::Header, next: &Self::Header) -> bool;
}

/// Parses MPEG audio frames compatible with `self`, the first frame of the stream
impl FrameParser for Header {
	type Header = Header;

	const HEADER_LEN: usize = 4;

	fn parse(&self, bytes: &[u8]) -> Option<Header> {
		if !verify_frame_sync([bytes[0], bytes[1]]) {
			return None;
		}

		let header = Header::read(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
		header.filter(|header| header.cmp(self))
	}

	fn frame_len(header: &Header) -> u64 {
		u64::from(header.len)
	}

	fn is_continuation(header: &Header, next: &Header) -> bool {
		next.cmp(header)
	}
}

/// The number of bytes read at a time when walking the whole stream
const WALK_CHUNK_SIZE: usize = 64 * 1024;

/// The number of bytes read at a time when sampling frames
const SAMPLE_CHUNK_SIZE: usize = 4 * 1024;

/// The number of evenly spaced points to sample frames at, including the start and end of the stream
const SAMPLE_POINTS: u64 = 5;

/// The number of consecutive frames read at each sample point
const SAMPLE_BATCH_LEN: u32 = 8;

/// A buffered window over a reader, refilled in chunks as needed, which never reads past `end`
struct StreamBuffer<'a, R> {
	reader: &'a mut R,
	buf: Vec<u8>,
	/// The offset of `buf[0]` in the reader
	buf_start: u64,
	/// Whether the reader is positioned at the end of `buf`
	reader_at_buf_end: bool,
	end: u64,
	chunk_size: usize,
}

impl<'a, R> StreamBuffer<'a, R>
where
	R: Read + Seek,
{
	fn new(reader: &'a mut R, end: u64, chunk_size: usize) -> Self {
		Self {
			reader,
			buf: Vec::with_capacity(chunk_size),
			buf_start: 0,
			reader_at_buf_end: false,
			end,
			chunk_size,
		}
	}

	/// Returns the `len` bytes at `pos`, or `None` if they extend past the end of the stream
	fn get(&mut self, pos: u64, len: usize) -> io::Result<Option<&[u8]>> {
		let buf_end = self.buf_start + self.buf.len() as u64;
		if pos < self.buf_start || pos + len as u64 > buf_end {
			self.fill(pos, len)?;
		}

		let start = (pos - self.buf_start) as usize;
		Ok(self.buf.get(start..start + len))
	}

	/// Fills the buffer starting at `pos`, reusing what's already buffered where possible
	fn fill(&mut self, pos: u64, min_len: usize) -> io::Result<()> {
		let buf_end = self.buf_start + self.buf.len() as u64;
		if self.reader_at_buf_end
			&& pos >= self.buf_start
			&& pos <= buf_end + self.chunk_size as u64
		{
			// `pos` is in or shortly after the buffer, continue reading where we left off
			let keep_from = pos.min(buf_end);
			self.buf.drain(..(keep_from - self.buf_start) as usize);
			self.buf_start = keep_from;
		} else {
			self.reader.seek(SeekFrom::Start(pos))?;
			self.buf.clear();
			self.buf_start = pos;
		}

		let read_end = self
			.end
			.min(pos.saturating_add(self.chunk_size.max(min_len) as u64));
		let to_read = read_end.saturating_sub(self.buf_start + self.buf.len() as u64) as usize;

		let mut filled = self.buf.len();
		self.buf.resize(filled + to_read, 0);
		while filled < self.buf.len() {
			match self.reader.read(&mut self.buf[filled..]) {
				Ok(0) => break,
				Ok(read) => filled += read,
				Err(e) if e.kind() == io::ErrorKind::Interrupted => {},
				Err(e) => {
					self.buf.truncate(filled);
					self.reader_at_buf_end = false;
					return Err(e);
				},
			}
		}

		self.buf.truncate(filled);
		self.reader_at_buf_end = true;

		// Drop anything read before `pos`
		let skip = ((pos - self.buf_start) as usize).min(self.buf.len());
		self.buf.drain(..skip);
		self.buf_start += skip as u64;

		Ok(())
	}

	/// Parses the header of a frame at `pos`
	fn frame_at<P>(&mut self, pos: u64, parser: &P) -> io::Result<Option<P::Header>>
	where
		P: FrameParser,
	{
		Ok(self
			.get(pos, P::HEADER_LEN)?
			.and_then(|bytes| parser.parse(bytes)))
	}

	/// Searches for the next frame at or after `pos`
	///
	/// To avoid stopping at a false frame sync, the frame must be followed by a frame that continues it,
	/// or the end of the stream.
	fn resync<P>(&mut self, mut pos: u64, parser: &P) -> io::Result<Option<(u64, P::Header)>>
	where
		P: FrameParser,
	{
		while pos < self.end {
			if let Some(header) = self.frame_at(pos, parser)? {
				let len = P::frame_len(&header);
				let next = pos + len;
				if next == self.end {
					return Ok(Some((pos, header)));
				}

				// Buffer both headers at once, rather than seeking back and forth between them
				self.get(pos, len as usize + P::HEADER_LEN)?;
				if let Some(next_header) = self.frame_at(next, parser)?
					&& P::is_continuation(&header, &next_header)
				{
					return Ok(Some((pos, header)));
				}
			}

			pos += 1;
		}

		Ok(None)
	}
}

/// Calls `on_frame` with the offset and header of each frame in `start..end`
///
/// Junk between frames is skipped. If a frame doesn't continue the previous one (e.g. the channel
/// layout changes), a new run of frames is searched for from that frame.
pub(crate) fn walk<R, P>(
	reader: &mut R,
	parser: &P,
	start: u64,
	end: u64,
	mut on_frame: impl FnMut(u64, &P::Header),
) -> io::Result<()>
where
	R: Read + Seek,
	P: FrameParser,
{
	let mut stream = StreamBuffer::new(reader, end, WALK_CHUNK_SIZE);

	let mut previous = None;
	let mut pos = start;
	while pos < end {
		let header = match stream.frame_at(pos, parser)? {
			Some(header)
				if previous
					.as_ref()
					.is_none_or(|previous| P::is_continuation(previous, &header)) =>
			{
				header
			},
			_ => {
				log::debug!("Lost frame sync at {pos}, searching for the next frame");
				let Some((next_pos, header)) = stream.resync(pos, parser)? else {
					break;
				};

				pos = next_pos;
				header
			},
		};

		on_frame(pos, &header);

		// Always make progress, even if a parser allows empty frames
		pos += P::frame_len(&header).max(1);
		previous = Some(header);
	}

	Ok(())
}

/// Samples batches of frames throughout `start..end`, returning their bitrate if they all share one
///
/// Only sampling the start of the stream isn't enough, as VBR streams often start with silence encoded
/// at the lowest bitrate.
///
/// If no frames are found, this falls back to the bitrate of `first_frame`.
pub(super) fn sample_constant_bitrate<R>(
	reader: &mut R,
	first_frame: &Header,
	start: u64,
	end: u64,
) -> io::Result<Option<u32>>
where
	R: Read + Seek,
{
	let mut stream = StreamBuffer::new(reader, end, SAMPLE_CHUNK_SIZE);

	// Leave room for a full batch at the last point
	let batch_size = u64::from(first_frame.len * SAMPLE_BATCH_LEN);
	let span = end.saturating_sub(start).saturating_sub(batch_size);

	let mut bitrate = None;
	for point in 0..SAMPLE_POINTS {
		let Some((mut pos, mut header)) =
			stream.resync(start + span * point / (SAMPLE_POINTS - 1), first_frame)?
		else {
			continue;
		};

		for _ in 0..SAMPLE_BATCH_LEN {
			if *bitrate.get_or_insert(header.bitrate) != header.bitrate {
				return Ok(None);
			}

			pos += u64::from(header.len);
			match stream.frame_at(pos, first_frame)? {
				Some(next) => header = next,
				None => break,
			}
		}
	}

	Ok(Some(bitrate.unwrap_or(first_frame.bitrate)))
}

#[cfg(test)]
mod tests {
	use super::{sample_constant_bitrate, walk};
	use crate::mpeg::header::Header;

	use std::io::{Cursor, Read, Seek, SeekFrom};

	/// MPEG-1 Layer III, 44.1 kHz, no padding, mono, with a bitrate index of 0
	const BASE_HEADER: u32 = 0xFFFB_00C0;

	/// Builds a stream of frames with the given bitrate indices, and an empty payload
	fn stream(bitrate_indices: impl IntoIterator<Item = u32>) -> Vec<u8> {
		let mut stream = Vec::new();
		for index in bitrate_indices {
			let header = BASE_HEADER | (index << 12);
			let len = Header::read(header).unwrap().len as usize;

			stream.extend(header.to_be_bytes());
			stream.resize(stream.len() + len - 4, 0);
		}

		stream
	}

	fn count_frames(stream: &[u8], first_frame: &Header) -> u64 {
		let mut frames = 0;
		walk(
			&mut Cursor::new(stream),
			first_frame,
			0,
			stream.len() as u64,
			|_, _| frames += 1,
		)
		.unwrap();

		frames
	}

	fn first_frame(stream: &[u8]) -> Header {
		Header::read(u32::from_be_bytes(stream[..4].try_into().unwrap())).unwrap()
	}

	/// Tracks the number of bytes read
	struct CountingReader<R> {
		inner: R,
		read: u64,
	}

	impl<R: Read> Read for CountingReader<R> {
		fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
			let read = self.inner.read(buf)?;
			self.read += read as u64;
			Ok(read)
		}
	}

	impl<R: Seek> Seek for CountingReader<R> {
		fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
			self.inner.seek(pos)
		}
	}

	#[test_log::test]
	fn count() {
		// 128 kbps, and alternating between 32 and 320 kbps
		for stream in [
			stream([9; 1000]),
			stream((0..1000).map(|i| if i % 3 == 0 { 1 } else { 14 })),
		] {
			assert_eq!(count_frames(&stream, &first_frame(&stream)), 1000);
		}
	}

	#[test_log::test]
	fn count_skips_junk() {
		let mut data = stream([9; 10]);
		// Junk, including a false frame sync (a valid 128 kbps header, not followed by another frame)
		data.extend([0x00, 0xFF, 0xFB, 0x90, 0xC0, 0x00, 0xFF]);
		data.extend(stream([1; 10]));
		data.extend(b"ID3\x04\x00\x00\x00\x00\x00\x00");
		data.extend(stream([14; 10]));

		assert_eq!(count_frames(&data, &first_frame(&data)), 30);
	}

	#[test_log::test]
	fn unusable_xing_frame_not_counted() {
		use crate::config::ParseOptions;
		use crate::file::AudioFile;
		use crate::mpeg::MpegFile;

		// A Xing header with no flags set, as written by GStreamer's `xingmux` when nothing is known
		// about the stream, followed by 100 audio frames
		let mut data = stream([9]);
		data[21..29].copy_from_slice(b"Xing\0\0\0\0");
		data.extend(stream((0..100).map(|i| if i % 2 == 0 { 1 } else { 14 })));

		let file = MpegFile::read_from(&mut Cursor::new(data), ParseOptions::new()).unwrap();

		// 100 frames * 1152 samples / 44100 Hz
		assert_eq!(file.properties().duration().as_millis(), 2612);
	}

	#[test_log::test]
	fn sampling() {
		// A silent intro at 32 kbps, followed by the rest of the stream at 128 kbps
		let vbr = stream((0..1000).map(|i| if i < 100 { 1 } else { 9 }));
		let first = first_frame(&vbr);
		let end = vbr.len() as u64;
		assert_eq!(
			sample_constant_bitrate(&mut Cursor::new(&vbr), &first, 0, end).unwrap(),
			None
		);

		// Differing only at the end
		let vbr = stream((0..1000).map(|i| if i < 995 { 9 } else { 1 }));
		let end = vbr.len() as u64;
		assert_eq!(
			sample_constant_bitrate(&mut Cursor::new(&vbr), &first, 0, end).unwrap(),
			None
		);

		// The bitrate is constant, only a fraction of the stream should be read
		let cbr = stream([9; 1000]);
		let end = cbr.len() as u64;
		let mut reader = CountingReader {
			inner: Cursor::new(&cbr),
			read: 0,
		};
		assert_eq!(
			sample_constant_bitrate(&mut reader, &first, 0, end).unwrap(),
			Some(128)
		);
		assert!(
			reader.read < end / 10,
			"read {} of {end} bytes",
			reader.read
		);
	}
}

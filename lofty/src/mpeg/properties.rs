use super::header::{ChannelMode, Emphasis, Header, Layer, MpegVersion, VbrHeader, VbrHeaderType};
use crate::mpeg::error::MpegParseError;
use crate::mpeg::header::rev_search_for_frame_header;
use crate::properties::{ChannelMask, FileProperties};
use crate::util::math::RoundedDivision;

use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;

/// An MPEG file's audio properties
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct MpegProperties {
	pub(crate) version: MpegVersion,
	pub(crate) layer: Layer,
	pub(crate) duration: Duration,
	pub(crate) overall_bitrate: u32,
	pub(crate) audio_bitrate: u32,
	pub(crate) sample_rate: u32,
	pub(crate) channels: u8,
	pub(crate) channel_mode: ChannelMode,
	pub(crate) mode_extension: Option<u8>,
	pub(crate) copyright: bool,
	pub(crate) original: bool,
	pub(crate) emphasis: Option<Emphasis>,
}

impl From<MpegProperties> for FileProperties {
	fn from(input: MpegProperties) -> Self {
		let MpegProperties {
			duration,
			overall_bitrate,
			audio_bitrate,
			sample_rate,
			channels,
			channel_mode,
			version: _,
			layer: _,
			copyright: _,
			emphasis: _,
			mode_extension: _,
			original: _,
		} = input;
		let channel_mask = match channel_mode {
			ChannelMode::SingleChannel => Some(ChannelMask::mono()),
			ChannelMode::Stereo | ChannelMode::JointStereo => Some(ChannelMask::stereo()),
			ChannelMode::DualChannel => None, // Cannot be represented by ChannelMask
		};
		Self {
			duration,
			overall_bitrate: Some(overall_bitrate),
			audio_bitrate: Some(audio_bitrate),
			sample_rate: Some(sample_rate),
			bit_depth: None,
			channels: Some(channels),
			channel_mask,
		}
	}
}

impl MpegProperties {
	/// Duration of the audio
	pub fn duration(&self) -> Duration {
		self.duration
	}

	/// Overall bitrate (kbps)
	pub fn overall_bitrate(&self) -> u32 {
		self.overall_bitrate
	}

	/// Audio bitrate (kbps)
	pub fn audio_bitrate(&self) -> u32 {
		self.audio_bitrate
	}

	/// Sample rate (Hz)
	pub fn sample_rate(&self) -> u32 {
		self.sample_rate
	}

	/// Channel count
	pub fn channels(&self) -> u8 {
		self.channels
	}

	/// MPEG version
	pub fn version(&self) -> &MpegVersion {
		&self.version
	}

	/// MPEG layer
	pub fn layer(&self) -> &Layer {
		&self.layer
	}

	/// MPEG channel mode
	pub fn channel_mode(&self) -> &ChannelMode {
		&self.channel_mode
	}

	/// A channel mode extension specifically for [`ChannelMode::JointStereo`]
	pub fn mode_extension(&self) -> Option<u8> {
		self.mode_extension
	}

	/// Whether the audio is copyrighted
	pub fn is_copyright(&self) -> bool {
		self.copyright
	}

	/// Whether the media is original or a copy
	pub fn is_original(&self) -> bool {
		self.original
	}

	/// See [`Emphasis`]
	pub fn emphasis(&self) -> Option<Emphasis> {
		self.emphasis
	}
}

pub(super) fn read_properties<R>(
	properties: &mut MpegProperties,
	reader: &mut R,
	first_frame: (Header, u64),
	last_frame_offset: u64,
	vbr_header: Option<VbrHeader>,
	file_length: u64,
) -> Result<(), MpegParseError>
where
	R: Read + Seek,
{
	let first_frame_header = first_frame.0;
	let first_frame_offset = first_frame.1;

	properties.version = first_frame_header.version;
	properties.layer = first_frame_header.layer;
	properties.channel_mode = first_frame_header.channel_mode;
	properties.mode_extension = first_frame_header.mode_extension;
	properties.copyright = first_frame_header.copyright;
	properties.original = first_frame_header.original;
	properties.emphasis = first_frame_header.emphasis;
	properties.sample_rate = first_frame_header.sample_rate;
	properties.channels = if first_frame_header.channel_mode == ChannelMode::SingleChannel {
		1
	} else {
		2
	};

	if let Some(vbr_header) = vbr_header
		&& first_frame_header.sample_rate > 0
		&& vbr_header.is_valid()
	{
		log::debug!("MPEG: Valid VBR header; using it to calculate duration");

		let stream_len = match vbr_header.size {
			// The byte count is optional, fall back to measuring the stream
			0 => find_stream_end(reader, first_frame_header, last_frame_offset)?
				.and_then(|stream_end| stream_end.checked_sub(first_frame_offset)),
			size => Some(u64::from(size)),
		};

		let length = StreamLength::Frames {
			frames: u64::from(vbr_header.frames),
			stream_len,
		};
		set_length(properties, &first_frame_header, length, file_length);

		return Ok(());
	}

	// Nothing more we can do
	if first_frame_header.bitrate == 0 {
		return Ok(());
	}

	let Some(stream_end) = find_stream_end(reader, first_frame_header, last_frame_offset)? else {
		return Ok(());
	};

	let Some(stream_len) = stream_end.checked_sub(first_frame_offset) else {
		// Something is incredibly wrong with this file, just give up
		return Ok(());
	};

	// http://gabriel.mp3-tech.org/mp3infotag.html:
	//
	// "In the Info Tag, the "Xing" identification string (mostly at 0x24) of the header is replaced by "Info" in case of a CBR file."
	if matches!(vbr_header.map(|h| h.ty), Some(VbrHeaderType::Info)) {
		log::debug!("MPEG: Info header without a frame count, assuming CBR");
	} else {
		log::debug!("MPEG: No usable VBR header, assuming CBR");
	}

	log::warn!("MPEG: Using bitrate to estimate duration");
	set_length(
		properties,
		&first_frame_header,
		StreamLength::ConstantBitrate { stream_len },
		file_length,
	);

	Ok(())
}

/// How the duration of the stream is determined
#[derive(Copy, Clone)]
enum StreamLength {
	/// The exact number of audio frames, and the size of the stream if known
	Frames {
		frames: u64,
		stream_len: Option<u64>,
	},
	/// An estimate from the size of the stream, assuming every frame has the first frame's bitrate
	ConstantBitrate { stream_len: u64 },
}

fn set_length(
	properties: &mut MpegProperties,
	first_frame_header: &Header,
	length: StreamLength,
	file_length: u64,
) {
	let (duration, audio_bitrate) = match length {
		StreamLength::Frames { frames, stream_len } => {
			let sample_rate = u64::from(first_frame_header.sample_rate);
			let samples_per_frame = u64::from(first_frame_header.samples);

			let duration = (samples_per_frame * 1000 * frames).div_round(sample_rate);
			let audio_bitrate = stream_len
				.and_then(|stream_len| (stream_len * 8).checked_div(duration))
				.map(|bitrate| bitrate as u32);

			(duration, audio_bitrate)
		},
		StreamLength::ConstantBitrate { stream_len } => {
			let bitrate = first_frame_header.bitrate;
			let duration = (stream_len * 8).div_round(u64::from(bitrate));

			(duration, Some(bitrate))
		},
	};

	properties.duration = Duration::from_millis(duration);
	if let Some(audio_bitrate) = audio_bitrate {
		properties.audio_bitrate = audio_bitrate;
	}
	if let Some(overall_bitrate) = file_length.saturating_mul(8).checked_div(duration) {
		properties.overall_bitrate = overall_bitrate as u32;
	}
}

/// Searches backwards from `last_frame_offset` for the last frame, returning the offset of its end
fn find_stream_end<R>(
	reader: &mut R,
	first_frame_header: Header,
	last_frame_offset: u64,
) -> Result<Option<u64>, MpegParseError>
where
	R: Read + Seek,
{
	reader.seek(SeekFrom::Start(last_frame_offset))?;

	let mut pos = last_frame_offset;
	while pos > 0 {
		match rev_search_for_frame_header(reader, &mut pos) {
			Ok(Some(header)) if header.cmp(&first_frame_header) => {
				return Ok(Some(pos + u64::from(header.len)));
			},
			// Encountered some IO error, just break
			Err(_) => break,
			// No (matching) frame found, continue further back in the file
			_ => {},
		}
	}

	log::warn!("MPEG: Could not find last frame, properties will be incomplete");
	Ok(None)
}

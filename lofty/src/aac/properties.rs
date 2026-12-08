use crate::aac::header::ADTSHeader;
use crate::mp4::AudioObjectType;
use crate::mpeg::header::MpegVersion;
use crate::properties::{ChannelMask, FileProperties};
use crate::util::math::RoundedDivision;

use std::time::Duration;

/// An AAC file's audio properties
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AACProperties {
	pub(crate) version: MpegVersion,
	pub(crate) audio_object_type: AudioObjectType,
	pub(crate) duration: Duration,
	pub(crate) overall_bitrate: u32,
	pub(crate) audio_bitrate: u32,
	pub(crate) sample_rate: u32,
	pub(crate) channels: u8,
	pub(crate) channel_mask: Option<ChannelMask>,
	pub(crate) copyright: bool,
	pub(crate) original: bool,
}

impl AACProperties {
	/// MPEG version
	///
	/// The only possible variants are:
	///
	/// * [MpegVersion::V2]
	/// * [MpegVersion::V4]
	pub fn version(&self) -> MpegVersion {
		self.version
	}

	/// Audio object type
	///
	/// The only possible variants are:
	///
	/// * [AudioObjectType::AacMain]
	/// * [AudioObjectType::AacLowComplexity]
	/// * [AudioObjectType::AacScalableSampleRate]
	/// * [AudioObjectType::AacLongTermPrediction]
	pub fn audio_object_type(&self) -> AudioObjectType {
		self.audio_object_type
	}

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

	/// Channel mask
	pub fn channel_mask(&self) -> Option<ChannelMask> {
		self.channel_mask
	}

	/// Whether the audio is copyrighted
	pub fn copyright(&self) -> bool {
		self.copyright
	}

	/// Whether the media is original or a copy
	pub fn original(&self) -> bool {
		self.original
	}
}

impl From<AACProperties> for FileProperties {
	fn from(input: AACProperties) -> Self {
		FileProperties {
			duration: input.duration,
			overall_bitrate: Some(input.overall_bitrate),
			audio_bitrate: Some(input.audio_bitrate),
			sample_rate: Some(input.sample_rate),
			bit_depth: None,
			channels: Some(input.channels),
			channel_mask: input.channel_mask,
		}
	}
}

/// The length of an ADTS stream, accumulated from its frames
#[derive(Default)]
pub(super) struct StreamLength {
	/// The total size of the frames
	bytes: u64,
	/// The duration of the frames before the current run of `sample_rate`, in nanoseconds
	nanos: u128,
	/// The number of samples in the current run of `sample_rate`
	samples: u64,
	sample_rate: u32,
}

impl StreamLength {
	pub(super) fn add_frame(&mut self, header: &ADTSHeader) {
		// Without a sample rate, there's no way to tell how long the frame is
		if header.sample_rate == 0 {
			return;
		}

		if header.sample_rate != self.sample_rate {
			self.end_run();
			self.sample_rate = header.sample_rate;
		}

		self.bytes += u64::from(header.len);
		self.samples += u64::from(header.raw_data_blocks) * SAMPLES_PER_RAW_DATA_BLOCK;
	}

	fn end_run(&mut self) {
		if self.sample_rate > 0 {
			self.nanos += u128::from(self.samples) * 1_000_000_000 / u128::from(self.sample_rate);
		}

		self.samples = 0;
	}

	/// The duration of the stream in milliseconds
	fn duration_millis(&mut self) -> u64 {
		self.end_run();
		self.nanos.div_round(1_000_000) as u64
	}
}

/// Each raw data block holds 1024 samples per channel, at the sample rate in the header (for HE-AAC,
/// this is the core sample rate)
const SAMPLES_PER_RAW_DATA_BLOCK: u64 = 1024;

pub(super) fn read_properties(
	properties: &mut AACProperties,
	first_frame: ADTSHeader,
	mut stream_length: StreamLength,
	file_length: u64,
) {
	properties.version = first_frame.version;
	properties.audio_object_type = first_frame.audio_object_ty;
	properties.sample_rate = first_frame.sample_rate;
	properties.channels = first_frame.channels;

	match ChannelMask::from_mp4_channels(properties.channels) {
		Some(mask) => properties.channel_mask = Some(mask),
		None => {
			log::warn!(
				"Unable to create channel mask, invalid channel count: {}",
				properties.channels
			);
		},
	}

	properties.copyright = first_frame.copyright;
	properties.original = first_frame.original;

	let duration = stream_length.duration_millis();
	if duration == 0 {
		return;
	}

	properties.duration = Duration::from_millis(duration);
	properties.audio_bitrate = (stream_length.bytes * 8).div_round(duration) as u32;
	properties.overall_bitrate = file_length.saturating_mul(8).div_round(duration) as u32;
}

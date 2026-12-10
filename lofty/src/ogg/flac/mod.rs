pub(super) mod properties;
mod read;
pub(crate) mod write;

use super::tag::VorbisComments;
use crate::flac::FlacProperties;

use lofty_attr::LoftyFile;

/// An OGG FLAC file
///
/// ## Notes
///
/// * Pictures are stored in `PICTURE` metadata blocks, which are read into the [`VorbisComments`] tag.
///   When writing, any pictures in the tag will be written to their own `PICTURE` blocks.
#[derive(LoftyFile)]
#[lofty(read_fn = "read::read_from")]
pub struct OggFlacFile {
	/// The vorbis comments contained in the file
	///
	/// NOTE: While a `VORBIS_COMMENT` block isn't required, it will always be written.
	#[lofty(tag_type = "VorbisComments")]
	pub(crate) vorbis_comments_tag: VorbisComments,
	/// The file's audio properties
	pub(crate) properties: FlacProperties,
}

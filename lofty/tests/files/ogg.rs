use crate::util::temp_file;
use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::FileType;
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::TagType;

use std::fs::File;
use std::io::Seek;

// The tests for OGG Opus/Vorbis/Speex/FLAC are nearly identical
// We have the vendor string and a title stored in the tag

#[test_log::test]
fn opus_read() {
	read("tests/files/assets/minimal/full_test.opus", FileType::Opus)
}

#[test_log::test]
fn opus_write() {
	write("tests/files/assets/minimal/full_test.opus", FileType::Opus)
}

#[test_log::test]
fn opus_remove() {
	remove(
		"tests/files/assets/minimal/full_test.opus",
		TagType::VorbisComments,
	)
}

#[test_log::test]
fn flac_read() {
	// FLAC does **not** require a Vorbis comment block be present, this file has one
	read("tests/files/assets/minimal/full_test.flac", FileType::Flac)
}

#[test_log::test]
fn flac_write() {
	write("tests/files/assets/minimal/full_test.flac", FileType::Flac)
}

#[test_log::test]
fn flac_remove_vorbis_comments() {
	crate::util::remove_tag_test(
		"tests/files/assets/minimal/full_test.flac",
		TagType::VorbisComments,
	);
}

#[test_log::test]
fn ogg_flac_read() {
	read(
		"tests/files/assets/minimal/full_test.oga",
		FileType::OggFlac,
	)
}

#[test_log::test]
fn ogg_flac_write() {
	write(
		"tests/files/assets/minimal/full_test.oga",
		FileType::OggFlac,
	)
}

#[test_log::test]
fn ogg_flac_remove() {
	remove(
		"tests/files/assets/minimal/full_test.oga",
		TagType::VorbisComments,
	)
}

#[test_log::test]
fn vorbis_read() {
	read("tests/files/assets/minimal/full_test.ogg", FileType::Vorbis)
}

#[test_log::test]
fn vorbis_write() {
	write("tests/files/assets/minimal/full_test.ogg", FileType::Vorbis)
}

fn comments_len(file: &mut File) -> usize {
	file.rewind().unwrap();

	let packets = ogg_pager::Packets::read(file).unwrap();
	let comments = packets.get(1).expect("should have comment packet");
	comments.len()
}

#[test_log::test]
fn vorbis_comments_padding_rounds() {
	let original_len =
		comments_len(&mut File::open("tests/files/assets/minimal/full_test.ogg").unwrap());
	// Extra length for the implicit encoder field
	let comment_delta = "....ENCODER=Lavf58.76.100".len();

	let mut tagged_file = crate::util::read("tests/files/assets/minimal/full_test.ogg");

	// Padding should always round up to the nearest page boundary
	let preferred_padding = (ogg_pager::MAX_WRITTEN_CONTENT_SIZE / 2) as u32; // 4080
	let actual_padding = 8085;

	tagged_file
		.save(WriteOptions::new().preferred_padding(preferred_padding))
		.unwrap();

	let mut f = tagged_file.into_inner();
	let new_len = comments_len(&mut f);
	assert_eq!(new_len, original_len + comment_delta + actual_padding);
}

#[test_log::test]
fn vorbis_comments_disabled_padding() {
	let original_len =
		comments_len(&mut File::open("tests/files/assets/minimal/full_test.ogg").unwrap());

	let mut tagged_file = crate::util::read("tests/files/assets/minimal/full_test.ogg");
	tagged_file
		.save(WriteOptions::new().preferred_padding(0))
		.unwrap();

	let mut f = tagged_file.into_inner();
	let new_len = comments_len(&mut f);
	assert_eq!(new_len, original_len);
}

#[test_log::test]
fn vorbis_remove() {
	remove(
		"tests/files/assets/minimal/full_test.ogg",
		TagType::VorbisComments,
	)
}

#[test_log::test]
fn speex_read() {
	read("tests/files/assets/minimal/full_test.spx", FileType::Speex)
}

#[test_log::test]
fn speex_write() {
	write("tests/files/assets/minimal/full_test.spx", FileType::Speex)
}

#[test_log::test]
fn speex_remove() {
	remove(
		"tests/files/assets/minimal/full_test.spx",
		TagType::VorbisComments,
	)
}

fn read(path: &str, file_type: FileType) {
	let file = Probe::open(path)
		.unwrap()
		.options(ParseOptions::new().read_properties(false))
		.read()
		.unwrap();

	assert_eq!(file.file_type(), file_type);

	// Expecting 1 item: artist
	crate::util::verify_artist(&file, TagType::VorbisComments, "Foo artist", 1);
}

fn write(path: &str, file_type: FileType) {
	let mut tagged_file = crate::util::read(path);

	assert_eq!(tagged_file.file_type(), file_type);

	crate::util::set_artist(
		&mut tagged_file,
		TagType::VorbisComments,
		"Foo artist",
		"Bar artist",
		1,
	);

	// Now reread the file
	let mut file = tagged_file.into_inner();
	file.rewind().unwrap();

	let mut tagged_file = Probe::new(&mut file)
		.options(ParseOptions::new().read_properties(false))
		.guess_file_type()
		.unwrap()
		.read_bound()
		.unwrap();

	crate::util::set_artist(
		&mut tagged_file,
		TagType::VorbisComments,
		"Bar artist",
		"Foo artist",
		1,
	);
}

fn remove(path: &str, tag_type: TagType) {
	let mut file = temp_file(path);

	let tagged_file = Probe::new(&mut file)
		.options(ParseOptions::new().read_properties(false))
		.guess_file_type()
		.unwrap()
		.read()
		.unwrap();
	// Verify we have the artist
	assert!(
		tagged_file.tag(tag_type).is_some() && tagged_file.tag(tag_type).unwrap().item_count() == 1
	);

	file.rewind().unwrap();
	tag_type
		.remove_from(&mut file, WriteOptions::default())
		.unwrap();

	file.rewind().unwrap();
	let tagged_file = Probe::new(&mut file)
		.options(ParseOptions::new().read_properties(false))
		.guess_file_type()
		.unwrap()
		.read()
		.unwrap();

	// We can't completely remove the tag since metadata packets are mandatory, but it should be empty
	assert!(tagged_file.tag(tag_type).is_some());
	assert!(tagged_file.tag(tag_type).unwrap().is_empty());
}

#[test_log::test]
fn flac_with_id3v2() {
	use lofty::flac::FlacFile;

	let file = std::fs::read("tests/files/assets/flac_with_id3v2.flac").unwrap();
	let flac_file =
		FlacFile::read_from(&mut std::io::Cursor::new(file), ParseOptions::new()).unwrap();

	assert!(flac_file.id3v2().is_some());
	assert_eq!(
		flac_file.id3v2().unwrap().artist().as_deref(),
		Some("Foo artist")
	);

	assert!(flac_file.vorbis_comments().is_some());
}

// case TRACKNUMBER=11/22 (<current>/<total>)
#[test_log::test]
fn opus_issue_499() {
	use lofty::ogg::OpusFile;

	let file = std::fs::read("tests/files/assets/issue_499.opus").unwrap();
	let opus_file =
		OpusFile::read_from(&mut std::io::Cursor::new(file), ParseOptions::new()).unwrap();

	let comments = opus_file.vorbis_comments();
	assert_eq!(comments.track(), Some(11));
	assert_eq!(comments.track_total(), Some(22));
}

// case TRACKNUMBER=a5 (vinyl format)
#[test_log::test]
fn opus_issue_499_vinyl_track_number() {
	use lofty::ogg::OpusFile;

	let file = std::fs::read("tests/files/assets/issue_499_vinyl_track_number.opus").unwrap();
	let opus_file =
		OpusFile::read_from(&mut std::io::Cursor::new(file), ParseOptions::new()).unwrap();

	let comments = opus_file.vorbis_comments();
	assert_eq!(comments.track(), None);
	assert_eq!(comments.get("TRACKNUMBER"), Some("a5"));
}

#[test_log::test]
fn flac_remove_id3v2() {
	crate::util::remove_tag_test("tests/files/assets/flac_with_id3v2.flac", TagType::Id3v2);
}

#[test_log::test]
fn flac_try_write_non_empty_id3v2() {
	use lofty::id3::v2::Id3v2Tag;

	let mut tag = Id3v2Tag::default();
	tag.set_artist(String::from("Foo artist"));

	assert!(
		tag.save_to_path(
			"tests/files/assets/flac_with_id3v2.flac",
			WriteOptions::default()
		)
		.is_err()
	);
}

#[test_log::test]
fn read_no_properties_opus() {
	crate::util::no_properties_test("tests/files/assets/minimal/full_test.opus");
}

#[test_log::test]
fn read_no_tags_opus() {
	crate::util::no_tag_test("tests/files/assets/minimal/full_test.opus", Some(0));
}

#[test_log::test]
fn read_no_properties_vorbis() {
	crate::util::no_properties_test("tests/files/assets/minimal/full_test.ogg");
}

#[test_log::test]
fn read_no_tags_vorbis() {
	crate::util::no_tag_test("tests/files/assets/minimal/full_test.ogg", Some(0));
}

#[test_log::test]
fn read_no_properties_speex() {
	crate::util::no_properties_test("tests/files/assets/minimal/full_test.spx");
}

#[test_log::test]
fn read_no_tags_speex() {
	crate::util::no_tag_test("tests/files/assets/minimal/full_test.spx", Some(0));
}

#[test_log::test]
fn ogg_flac_pictures_are_written_to_picture_blocks() {
	use lofty::ogg::{OggFlacFile, OggPictureStorage};
	use lofty::picture::{Picture, PictureInformation, PictureType};

	let mut file = temp_file("tests/files/assets/minimal/full_test.oga");
	let mut f = OggFlacFile::read_from(&mut file, ParseOptions::new()).unwrap();
	file.rewind().unwrap();

	f.vorbis_comments_mut()
		.insert_picture(
			Picture::unchecked(Vec::new())
				.pic_type(PictureType::CoverFront)
				.build(),
			Some(PictureInformation {
				width: 200,
				height: 200,
				color_depth: 0,
				num_colors: 16,
			}),
		)
		.unwrap();
	f.save_to(&mut file, WriteOptions::default()).unwrap();

	// The mapping packet counts the header packets: the `VORBIS_COMMENT` block, then the picture,
	// the last metadata block
	file.rewind().unwrap();
	let packets = ogg_pager::Packets::read(&mut file).unwrap();
	assert_eq!(&packets.get(0).unwrap()[7..9], &[0, 2]);
	assert_eq!(packets.get(1).unwrap()[0], 4);
	assert_eq!(packets.get(2).unwrap()[0], 0x80 | 6);

	file.rewind().unwrap();
	let f = OggFlacFile::read_from(&mut file, ParseOptions::new()).unwrap();
	assert_eq!(f.vorbis_comments().pictures().len(), 1);
	assert_eq!(f.vorbis_comments().artist().as_deref(), Some("Foo artist"));
	assert_eq!(f.properties().duration().as_millis(), 1428);
}

#[test_log::test]
fn ogg_flac_unknown_header_packet_count() {
	use lofty::ogg::OggFlacFile;

	// The mapping packet's header packet count, 0 for unknown, and the first page's checksum
	const FIRST_PAGE_SIZE: usize = 79;
	const HEADER_PACKET_COUNT: std::ops::Range<usize> = 35..37;
	const CHECKSUM: std::ops::Range<usize> = 22..26;

	let mut bytes = std::fs::read("tests/files/assets/minimal/full_test.oga").unwrap();
	bytes[HEADER_PACKET_COUNT].fill(0);
	bytes[CHECKSUM].fill(0);
	let checksum = ogg_pager::crc32(&bytes[..FIRST_PAGE_SIZE]);
	bytes[CHECKSUM].copy_from_slice(&checksum.to_le_bytes());

	let f = OggFlacFile::read_from(&mut std::io::Cursor::new(bytes), ParseOptions::new()).unwrap();
	assert_eq!(f.vorbis_comments().artist().as_deref(), Some("Foo artist"));
	assert_eq!(f.properties().duration().as_millis(), 1428);
}

#[test_log::test]
fn read_no_properties_ogg_flac() {
	crate::util::no_properties_test("tests/files/assets/minimal/full_test.oga");
}

#[test_log::test]
fn read_no_tags_ogg_flac() {
	crate::util::no_tag_test("tests/files/assets/minimal/full_test.oga", Some(0));
}

/// The pages of an Ogg file, each as its bytes
fn ogg_pages(bytes: &[u8]) -> Vec<Vec<u8>> {
	let mut pages = Vec::new();
	let mut at = 0;
	while at < bytes.len() {
		let segment_count = usize::from(bytes[at + 26]);
		let segments = &bytes[at + 27..at + 27 + segment_count];
		let end = at + 27 + segment_count + segments.iter().map(|&s| usize::from(s)).sum::<usize>();
		pages.push(bytes[at..end].to_vec());
		at = end;
	}
	pages
}

/// Rewrite the serial number, sequence number, and checksum of an Ogg page
fn renumber_page(page: &mut [u8], serial: u32, sequence: u32) {
	page[14..18].copy_from_slice(&serial.to_le_bytes());
	page[18..22].copy_from_slice(&sequence.to_le_bytes());
	page[22..26].fill(0);
	let checksum = ogg_pager::crc32(page);
	page[22..26].copy_from_slice(&checksum.to_le_bytes());
}

fn page_serial(page: &[u8]) -> u32 {
	u32::from_le_bytes(page[14..18].try_into().unwrap())
}

/// The pages of `full_test.oga`: the mapping packet, the `VORBIS_COMMENT` block, then audio
fn ogg_flac_pages() -> Vec<Vec<u8>> {
	ogg_pages(&std::fs::read("tests/files/assets/minimal/full_test.oga").unwrap())
}

/// The pages of `full_test.oga` with its `VORBIS_COMMENT` block moved onto its first audio page
fn ogg_flac_sharing_pages() -> Vec<Vec<u8>> {
	let pages = ogg_flac_pages();
	let (comment_page, audio_page) = (&pages[1], &pages[2]);
	let comment_segments = usize::from(comment_page[26]);
	let audio_segments = usize::from(audio_page[26]);
	let mut shared = audio_page[..26].to_vec();
	shared.push((comment_segments + audio_segments) as u8);
	shared.extend(&comment_page[27..27 + comment_segments]);
	shared.extend(&audio_page[27..27 + audio_segments]);
	shared.extend(&comment_page[27 + comment_segments..]);
	shared.extend(&audio_page[27 + audio_segments..]);

	let serial = page_serial(&pages[0]);
	let mut sharing = vec![pages[0].clone()];
	for (sequence, mut page) in [shared]
		.into_iter()
		.chain(pages[3..].iter().cloned())
		.enumerate()
	{
		renumber_page(&mut page, serial, sequence as u32 + 1);
		sharing.push(page);
	}
	sharing
}

#[test_log::test]
fn ogg_flac_write_keeps_audio_sharing_the_last_header_page() {
	use lofty::ogg::OggFlacFile;

	let bytes = ogg_flac_sharing_pages().concat();
	let audio_packets = |bytes: &[u8]| {
		let packets = ogg_pager::Packets::read(&mut std::io::Cursor::new(bytes)).unwrap();
		packets
			.iter()
			.skip(2)
			.map(<[u8]>::to_vec)
			.collect::<Vec<_>>()
	};
	let original_audio = audio_packets(&bytes);

	let mut file = std::io::Cursor::new(bytes);
	let mut f = OggFlacFile::read_from(&mut file, ParseOptions::new()).unwrap();
	assert_eq!(f.vorbis_comments().artist().as_deref(), Some("Foo artist"));
	assert_eq!(f.properties().duration().as_millis(), 1428);

	f.vorbis_comments_mut()
		.set_artist(String::from("Bar artist"));
	file.rewind().unwrap();
	f.save_to(&mut file, WriteOptions::default()).unwrap();

	assert_eq!(audio_packets(file.get_ref()), original_audio);
	file.rewind().unwrap();
	let f = OggFlacFile::read_from(&mut file, ParseOptions::new()).unwrap();
	assert_eq!(f.vorbis_comments().artist().as_deref(), Some("Bar artist"));
	assert_eq!(f.properties().duration().as_millis(), 1428);
}

#[test_log::test]
fn ogg_flac_write_fails_on_a_damaged_page() {
	let pages = ogg_flac_pages();
	let mut bytes = pages.concat();
	// Break the magic of the last audio page
	let last_page = bytes.len() - pages.last().unwrap().len();
	bytes[last_page] = b'X';
	assert_ogg_flac_write_refused(&bytes);
}

/// `full_test.oga` with a picture, left at its start
fn ogg_flac_with_picture() -> File {
	use lofty::ogg::{OggFlacFile, OggPictureStorage};
	use lofty::picture::{Picture, PictureInformation, PictureType};

	let mut file = temp_file("tests/files/assets/minimal/full_test.oga");
	let mut f = OggFlacFile::read_from(&mut file, ParseOptions::new()).unwrap();
	f.vorbis_comments_mut()
		.insert_picture(
			Picture::unchecked(Vec::new())
				.pic_type(PictureType::CoverFront)
				.build(),
			Some(PictureInformation::default()),
		)
		.unwrap();
	file.rewind().unwrap();
	f.save_to(&mut file, WriteOptions::default()).unwrap();
	file.rewind().unwrap();
	file
}

#[test_log::test]
fn ogg_flac_pictures_are_not_read_without_tags() {
	use lofty::ogg::{OggFlacFile, OggPictureStorage};

	let mut file = ogg_flac_with_picture();
	let f = OggFlacFile::read_from(&mut file, ParseOptions::new().read_tags(false)).unwrap();
	assert!(f.vorbis_comments().pictures().is_empty());
}

#[test_log::test]
fn ogg_flac_unknown_header_packet_count_reads_to_the_last_block() {
	use lofty::ogg::{OggFlacFile, OggPictureStorage};

	let mut file = ogg_flac_with_picture();
	let mut bytes = Vec::new();
	std::io::Read::read_to_end(&mut file, &mut bytes).unwrap();
	let mut pages = ogg_pages(&bytes);
	pages[0][35..37].fill(0);
	let serial = page_serial(&pages[0]);
	renumber_page(&mut pages[0], serial, 0);

	let f = OggFlacFile::read_from(
		&mut std::io::Cursor::new(pages.concat()),
		ParseOptions::new(),
	)
	.unwrap();
	assert_eq!(f.vorbis_comments().artist().as_deref(), Some("Foo artist"));
	assert_eq!(f.vorbis_comments().pictures().len(), 1);
	assert_eq!(f.properties().duration().as_millis(), 1428);
}

#[test_log::test]
fn ogg_flac_reads_its_own_logical_stream() {
	use lofty::ogg::OggFlacFile;

	let pages = ogg_flac_pages();
	let serial = page_serial(&pages[0]);
	let other = serial.wrapping_add(1);

	// Another stream's first page beside the Ogg FLAC one's, and its audio past the end of it
	let mut other_first_page = pages[0].clone();
	renumber_page(&mut other_first_page, other, 0);
	let mut other_audio_page = pages[3].clone();
	other_audio_page[6..14].copy_from_slice(&u64::MAX.wrapping_sub(1).to_le_bytes());
	renumber_page(&mut other_audio_page, other, 1);
	let mut bytes = pages[0].clone();
	bytes.extend(other_first_page);
	for page in &pages[1..] {
		bytes.extend(page);
	}
	bytes.extend(other_audio_page);

	let mut file = std::io::Cursor::new(bytes.clone());
	let mut f = OggFlacFile::read_from(&mut file, ParseOptions::new()).unwrap();
	assert_eq!(f.vorbis_comments().artist().as_deref(), Some("Foo artist"));
	assert_eq!(f.properties().duration().as_millis(), 1428);

	// Its pages can't be renumbered apart from the other stream's
	f.vorbis_comments_mut()
		.set_artist(String::from("Bar artist"));
	file.rewind().unwrap();
	assert!(f.save_to(&mut file, WriteOptions::default()).is_err());
	assert_eq!(file.into_inner(), bytes);
}

#[test_log::test]
fn ogg_flac_length_is_its_first_link() {
	use lofty::ogg::OggFlacFile;

	let pages = ogg_flac_pages();
	let other = page_serial(&pages[0]).wrapping_add(1);

	// A shorter stream chained after it: its headers and first audio page
	let mut bytes = pages.concat();
	for (sequence, page) in pages[..3].iter().enumerate() {
		let mut page = page.clone();
		renumber_page(&mut page, other, sequence as u32);
		bytes.extend(page);
	}

	let mut file = std::io::Cursor::new(bytes.clone());
	let mut f = OggFlacFile::read_from(&mut file, ParseOptions::new()).unwrap();
	assert_eq!(f.properties().duration().as_millis(), 1428);

	f.vorbis_comments_mut()
		.set_artist(String::from("Bar artist"));
	file.rewind().unwrap();
	assert!(f.save_to(&mut file, WriteOptions::default()).is_err());
	assert_eq!(file.into_inner(), bytes);
}

#[test_log::test]
fn ogg_flac_length_passes_over_pages_no_packet_ends_on() {
	use lofty::ogg::OggFlacFile;

	let mut pages = ogg_flac_pages();
	let serial = page_serial(&pages[0]);
	let last = pages.len() - 1;
	pages[last][6..14].copy_from_slice(&u64::MAX.to_le_bytes());
	renumber_page(&mut pages[last], serial, last as u32);

	// The page before it ends at 50,688 samples, of 48 kHz
	let f = OggFlacFile::read_from(
		&mut std::io::Cursor::new(pages.concat()),
		ParseOptions::new(),
	)
	.unwrap();
	assert_eq!(f.properties().duration().as_millis(), 1056);
}

#[test_log::test]
fn ogg_flac_stream_info_of_the_wrong_size() {
	use lofty::ogg::OggFlacFile;

	let mut pages = ogg_flac_pages();
	let serial = page_serial(&pages[0]);
	// The STREAMINFO block header's length, after the page header and the mapping packet's start
	pages[0][28 + 16] = 33;
	renumber_page(&mut pages[0], serial, 0);

	assert!(
		OggFlacFile::read_from(
			&mut std::io::Cursor::new(pages.concat()),
			ParseOptions::new()
		)
		.is_err()
	);
}

/// Checks that saving `bytes`, a damaged Ogg FLAC file, fails and leaves it as it was
fn assert_ogg_flac_write_refused(bytes: &[u8]) {
	use lofty::ogg::OggFlacFile;

	let mut file = std::io::Cursor::new(bytes.to_vec());
	let mut f = OggFlacFile::read_from(&mut file, ParseOptions::new()).unwrap();
	f.vorbis_comments_mut()
		.set_artist(String::from("Bar artist"));
	file.rewind().unwrap();
	assert!(f.save_to(&mut file, WriteOptions::default()).is_err());
	assert_eq!(file.into_inner(), bytes);
}

#[test_log::test]
fn ogg_flac_write_fails_on_damaged_audio() {
	let mut pages = ogg_flac_pages();
	// A byte of audio, past the page header and its segment table
	let at = 27 + usize::from(pages[2][26]) + 100;
	pages[2][at] ^= 0x01;
	assert_ogg_flac_write_refused(&pages.concat());
}

#[test_log::test]
fn ogg_flac_write_fails_on_a_missing_page() {
	let mut pages = ogg_flac_pages();
	let serial = page_serial(&pages[0]);
	let last = pages.len() - 1;
	renumber_page(&mut pages[last], serial, last as u32 + 1);
	assert_ogg_flac_write_refused(&pages.concat());
}

#[test_log::test]
fn ogg_flac_length_of_audio_on_the_last_header_page() {
	use lofty::ogg::OggFlacFile;

	// The stream's only audio page is the one holding its last metadata block, which another
	// stream's page follows, and its STREAMINFO doesn't give its length
	let mut pages = ogg_flac_sharing_pages();
	let serial = page_serial(&pages[0]);
	let mut other_page = pages.pop().unwrap();
	renumber_page(&mut other_page, serial.wrapping_add(1), 0);
	pages.push(other_page);
	// The low 4 bits of STREAMINFO's 13th byte and the 4 after it: its total sample count
	const TOTAL_SAMPLES: usize = 28 + 17 + 13;
	pages[0][TOTAL_SAMPLES] &= 0xF0;
	pages[0][TOTAL_SAMPLES + 1..TOTAL_SAMPLES + 5].fill(0);
	renumber_page(&mut pages[0], serial, 0);

	let f = OggFlacFile::read_from(
		&mut std::io::Cursor::new(pages.concat()),
		ParseOptions::new(),
	)
	.unwrap();
	assert_eq!(f.properties().duration().as_millis(), 1056);
}

#[test_log::test]
fn ogg_flac_length_passes_over_pages_failing_their_checksum() {
	use lofty::ogg::OggFlacFile;

	let mut pages = ogg_flac_pages();
	let last = pages.len() - 1;
	pages[last][6..14].copy_from_slice(&u64::MAX.wrapping_sub(1).to_le_bytes());

	let f = OggFlacFile::read_from(
		&mut std::io::Cursor::new(pages.concat()),
		ParseOptions::new(),
	)
	.unwrap();
	assert_eq!(f.properties().duration().as_millis(), 1056);
}

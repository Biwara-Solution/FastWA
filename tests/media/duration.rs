use fastwa_core::duration::duration_seconds;
use fastwa_core::port::{Spool, SpoolId};
use fastwa_server::spool::FileSpool;

const QUOTA: u64 = 64 * 1024 * 1024;

fn spooled(bytes: &[u8]) -> (tempfile::TempDir, FileSpool, SpoolId) {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let id = spool.create().unwrap();
    spool.append(id, bytes).unwrap();
    spool.finish(id).unwrap();
    (dir, spool, id)
}

fn seconds_of(bytes: &[u8]) -> Option<u32> {
    let (_dir, spool, id) = spooled(bytes);
    duration_seconds(&spool, id)
}

fn ogg_page(granule: u64, payload: &[u8]) -> Vec<u8> {
    let mut page = b"OggS\0\0".to_vec();
    page.extend_from_slice(&granule.to_le_bytes());
    page.extend_from_slice(&[0; 12]);
    page.push(1);
    page.push(u8::try_from(payload.len()).unwrap());
    page.extend_from_slice(payload);
    page
}

fn opus_head(pre_skip: u16) -> Vec<u8> {
    let mut head = b"OpusHead".to_vec();
    head.extend_from_slice(&[1, 1]);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&48_000_u32.to_le_bytes());
    head.extend_from_slice(&[0, 0, 0]);
    head
}

pub(crate) fn opus_note(pre_skip: u16, last_granule: u64) -> Vec<u8> {
    [
        ogg_page(0, &opus_head(pre_skip)),
        ogg_page(0, b"OpusTags"),
        ogg_page(960, &[1; 40]),
        ogg_page(last_granule, &[2; 40]),
    ]
    .concat()
}

fn mp4_box(name: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut bytes = u32::try_from(payload.len() + 8)
        .unwrap()
        .to_be_bytes()
        .to_vec();
    bytes.extend_from_slice(&name);
    bytes.extend_from_slice(payload);
    bytes
}

pub(crate) fn mvhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
    let mut body = vec![0; 100];
    body[12..16].copy_from_slice(&timescale.to_be_bytes());
    body[16..20].copy_from_slice(&duration.to_be_bytes());
    mp4_box(*b"mvhd", &body)
}

fn mvhd_v1(timescale: u32, duration: u64) -> Vec<u8> {
    let mut body = vec![0; 112];
    body[0] = 1;
    body[20..24].copy_from_slice(&timescale.to_be_bytes());
    body[24..32].copy_from_slice(&duration.to_be_bytes());
    mp4_box(*b"mvhd", &body)
}

pub(crate) fn mp4_with(moov_children: &[u8], moov_first: bool) -> Vec<u8> {
    let ftyp = mp4_box(*b"ftyp", b"isom\0\0\0\0isom");
    let mdat = mp4_box(*b"mdat", &[9; 4000]);
    let trak = mp4_box(*b"trak", &[0; 60]);
    let moov = mp4_box(*b"moov", &[trak, moov_children.to_vec()].concat());
    if moov_first {
        [ftyp, moov, mdat].concat()
    } else {
        [ftyp, mdat, moov].concat()
    }
}

fn element(id: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut bytes = id.to_vec();
    bytes.push(0x80 | u8::try_from(payload.len()).unwrap());
    bytes.extend_from_slice(payload);
    bytes
}

fn webm_with(duration: Option<f64>, scale: Option<u32>) -> Vec<u8> {
    let mut info = Vec::new();
    if let Some(scale) = scale {
        info.extend(element(&[0x2A, 0xD7, 0xB1], &scale.to_be_bytes()));
    }
    info.extend(element(b"\x4D\x80", b"fastwa"));
    if let Some(duration) = duration {
        info.extend(element(&[0x44, 0x89], &duration.to_be_bytes()));
    }
    let mut segment = element(&[0x11, 0x4D, 0x9B, 0x74], &[0; 20]);
    segment.extend(element(&[0x15, 0x49, 0xA9, 0x66], &info));
    let mut file = element(&[0x1A, 0x45, 0xDF, 0xA3], b"\x42\x82\x84webm");
    file.extend_from_slice(&[
        0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ]);
    file.extend(segment);
    file
}

#[test]
fn an_opus_note_is_measured_from_the_last_page_granule_less_the_pre_skip() {
    assert_eq!(seconds_of(&opus_note(312, 312 + 48_000 * 7)), Some(7));
}

#[test]
fn an_opus_length_is_rounded_to_the_nearest_second() {
    assert_eq!(seconds_of(&opus_note(0, 48_000 * 2 + 20_000)), Some(2));
    assert_eq!(seconds_of(&opus_note(0, 48_000 * 2 + 30_000)), Some(3));
}

#[test]
fn an_ogg_file_that_is_not_opus_has_no_length() {
    let vorbis = [
        ogg_page(0, b"\x01vorbis-identification"),
        ogg_page(48_000, &[2; 40]),
    ]
    .concat();

    assert_eq!(seconds_of(&vorbis), None);
}

#[test]
fn an_ogg_stream_with_no_finished_packet_has_no_length() {
    assert_eq!(seconds_of(&opus_note(0, u64::MAX)), None);
}

#[test]
fn an_mp4_is_measured_from_mvhd_whether_moov_comes_before_or_after_the_media() {
    for moov_first in [true, false] {
        let file = mp4_with(&mvhd_v0(1000, 12_400), moov_first);
        assert_eq!(seconds_of(&file), Some(12), "moov first: {moov_first}");
    }
}

#[test]
fn an_mp4_with_a_64_bit_mvhd_is_measured() {
    assert_eq!(seconds_of(&mp4_with(&mvhd_v1(600, 6_000), false)), Some(10));
}

#[test]
fn an_mp4_without_mvhd_or_with_a_zero_timescale_has_no_length() {
    assert_eq!(
        seconds_of(&mp4_with(&mp4_box(*b"udta", &[0; 8]), false)),
        None
    );
    assert_eq!(seconds_of(&mp4_with(&mvhd_v0(0, 100), false)), None);
}

#[test]
fn a_cut_short_mp4_has_no_length() {
    let file = mp4_with(&mvhd_v0(1000, 9_000), false);

    assert_eq!(seconds_of(&file[..file.len() - 150]), None);
}

#[test]
fn a_webm_is_measured_from_its_duration_and_timestamp_scale() {
    assert_eq!(
        seconds_of(&webm_with(Some(61_400.0), Some(1_000_000))),
        Some(61)
    );
    assert_eq!(seconds_of(&webm_with(Some(61_500.0), None)), Some(62));
    assert_eq!(
        seconds_of(&webm_with(Some(30.0), Some(1_000_000_000))),
        Some(30)
    );
}

#[test]
fn a_webm_without_a_duration_has_no_length() {
    assert_eq!(seconds_of(&webm_with(None, Some(1_000_000))), None);
}

#[test]
fn bytes_that_are_no_known_container_have_no_length() {
    assert_eq!(seconds_of(b"\xFF\xD8\xFF\xE0 not a clip"), None);
    assert_eq!(seconds_of(b""), None);
}

#[test]
fn a_voice_note_and_a_video_carry_their_length_into_the_message() {
    use std::sync::Arc;

    use fastwa_core::media::MediaKind;
    use fastwa_core::port::OutboundMedia;
    use fastwa_whatsapp::{video_options, voice_options};

    let (_dir, spool, id) = spooled(b"x");
    let spool: Arc<dyn Spool> = Arc::new(spool);
    let outbound = |kind, seconds| OutboundMedia {
        kind,
        mimetype: "audio/ogg".to_owned(),
        file_name: None,
        caption: None,
        spool: spool.clone(),
        file: id,
        length: 1,
        thumbnail: None,
        seconds,
    };

    assert_eq!(
        voice_options(&outbound(MediaKind::Voice, Some(9))).duration_seconds,
        Some(9)
    );
    assert_eq!(
        video_options(&outbound(MediaKind::Video, Some(31))).duration_seconds,
        Some(31)
    );
    assert_eq!(
        voice_options(&outbound(MediaKind::Voice, None)).duration_seconds,
        None
    );
}

use fastwa_core::media::{
    Format, MediaError, MediaKind, check, check_size, mime_for, needs_conversion, sniff,
};

const ELF: &[u8] = b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x03\x00>\x00";
const PE: &[u8] = b"MZ\x90\x00\x03\x00\x00\x00\x04\x00\x00\x00\xff\xff\x00\x00";

fn with_tail(head: &[u8]) -> Vec<u8> {
    let mut bytes = head.to_vec();
    bytes.resize(64, 0x41);
    bytes
}

fn ftyp(brand: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0, 0, 0, 0x18];
    bytes.extend_from_slice(b"ftyp");
    bytes.extend_from_slice(brand);
    bytes.resize(32, 0);
    bytes
}

fn riff(kind: &[u8]) -> Vec<u8> {
    let mut bytes = b"RIFF\x24\x00\x00\x00".to_vec();
    bytes.extend_from_slice(kind);
    bytes.resize(32, 0);
    bytes
}

#[test]
fn an_executable_named_jpg_is_refused() {
    for kind in [
        MediaKind::Image,
        MediaKind::Video,
        MediaKind::Voice,
        MediaKind::File,
    ] {
        assert_eq!(
            check(kind, &with_tail(ELF)),
            Err(MediaError::NotAllowed(kind))
        );
        assert_eq!(
            check(kind, &with_tail(PE)),
            Err(MediaError::NotAllowed(kind))
        );
    }
}

#[test]
fn a_script_is_refused_as_a_document_but_a_csv_passes() {
    for script in [
        &b"#!/bin/sh\nrm -rf /\n"[..],
        b"<?php system($_GET['c']);",
        b"  <script>alert(1)</script>",
        b"<!DOCTYPE html><html></html>",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
    ] {
        assert_eq!(
            check(MediaKind::File, script),
            Err(MediaError::NotAllowed(MediaKind::File))
        );
    }
    assert_eq!(
        check(MediaKind::File, b"nama,jumlah\nkopi,2\n"),
        Ok(Format::Text)
    );
}

#[test]
fn each_allowed_type_passes_for_its_kind() {
    let cases: Vec<(MediaKind, Vec<u8>, Format)> = vec![
        (
            MediaKind::Image,
            with_tail(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Format::Jpeg,
        ),
        (
            MediaKind::Image,
            with_tail(b"\x89PNG\r\n\x1a\n"),
            Format::Png,
        ),
        (MediaKind::Image, with_tail(b"GIF89a"), Format::Gif),
        (MediaKind::Image, riff(b"WEBP"), Format::Webp),
        (MediaKind::Video, ftyp(b"isom"), Format::Mp4),
        (MediaKind::Video, ftyp(b"mp42"), Format::Mp4),
        (MediaKind::Video, ftyp(b"qt  "), Format::QuickTime),
        (MediaKind::Video, ftyp(b"3gp4"), Format::ThreeGp),
        (
            MediaKind::Video,
            with_tail(&[0x1A, 0x45, 0xDF, 0xA3]),
            Format::Webm,
        ),
        (MediaKind::Video, riff(b"AVI "), Format::Avi),
        (MediaKind::Voice, with_tail(b"OggS"), Format::Ogg),
        (MediaKind::Voice, with_tail(b"ID3\x04"), Format::Mp3),
        (
            MediaKind::Voice,
            with_tail(&[0xFF, 0xFB, 0x90]),
            Format::Mp3,
        ),
        (
            MediaKind::Voice,
            with_tail(&[0xFF, 0xF1, 0x50]),
            Format::Aac,
        ),
        (MediaKind::Voice, ftyp(b"M4A "), Format::M4a),
        (MediaKind::Voice, with_tail(b"#!AMR\n"), Format::Amr),
        (MediaKind::Voice, riff(b"WAVE"), Format::Wav),
        (MediaKind::File, with_tail(b"%PDF-1.7"), Format::Pdf),
        (MediaKind::File, with_tail(b"PK\x03\x04"), Format::Zip),
        (
            MediaKind::File,
            with_tail(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]),
            Format::Ole,
        ),
        (MediaKind::File, with_tail(b"{\\rtf1"), Format::Rtf),
        (
            MediaKind::File,
            with_tail(&[0xFF, 0xD8, 0xFF]),
            Format::Jpeg,
        ),
        (
            MediaKind::File,
            "Pesanan siap, terima kasih".as_bytes().to_vec(),
            Format::Text,
        ),
    ];
    for (kind, bytes, expected) in cases {
        assert_eq!(check(kind, &bytes), Ok(expected), "{kind} {expected:?}");
    }
}

#[test]
fn a_type_outside_the_kind_is_refused() {
    assert_eq!(
        check(MediaKind::Image, &with_tail(b"%PDF-1.7")),
        Err(MediaError::NotAllowed(MediaKind::Image))
    );
    assert_eq!(
        check(MediaKind::Video, &with_tail(&[0xFF, 0xD8, 0xFF])),
        Err(MediaError::NotAllowed(MediaKind::Video))
    );
    assert_eq!(
        check(MediaKind::Voice, &ftyp(b"isom")),
        Err(MediaError::NotAllowed(MediaKind::Voice))
    );
    assert_eq!(sniff(&ftyp(b"heic")), None);
}

#[test]
fn an_empty_file_is_refused() {
    assert_eq!(check(MediaKind::File, b""), Err(MediaError::Empty));
}

#[test]
fn a_text_cut_inside_a_character_still_counts_as_text() {
    let mut bytes = "kopi ".as_bytes().to_vec();
    bytes.extend_from_slice(&"é".as_bytes()[..1]);
    assert_eq!(sniff(&bytes), Some(Format::Text));
}

#[test]
fn the_size_limit_is_inclusive() {
    assert_eq!(check_size(10, 10), Ok(()));
    assert_eq!(check_size(11, 10), Err(MediaError::TooLarge { limit: 10 }));
}

#[test]
fn the_mimetype_comes_from_the_bytes_except_for_ambiguous_documents() {
    assert_eq!(
        mime_for(MediaKind::Image, Format::Jpeg, Some("image/png")),
        "image/jpeg"
    );
    assert_eq!(
        mime_for(MediaKind::Voice, Format::Ogg, Some("audio/ogg")),
        "audio/ogg; codecs=opus"
    );
    assert_eq!(
        mime_for(
            MediaKind::File,
            Format::Zip,
            Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document")
        ),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    );
    assert_eq!(
        mime_for(MediaKind::File, Format::Text, Some("not a mime")),
        "text/plain"
    );
}

#[test]
fn only_video_that_is_not_plain_mp4_or_is_forced_gets_converted() {
    assert!(!needs_conversion(MediaKind::Video, Format::Mp4, false));
    assert!(needs_conversion(MediaKind::Video, Format::Mp4, true));
    assert!(needs_conversion(MediaKind::Video, Format::Webm, false));
    assert!(!needs_conversion(MediaKind::Image, Format::Webp, true));
}

fn config(overrides: &[(&str, &str)]) -> fastwa_server::config::Config {
    fastwa_server::config::Config::from_lookup(|name| {
        if name == "FASTWA_API_KEY" {
            return Some(fastwa_tests::rig::ADMIN_KEY.to_owned());
        }
        overrides
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    })
    .unwrap()
}

#[test]
fn the_media_limits_come_from_config() {
    let defaults = config(&[]);
    assert_eq!(defaults.max_media_bytes, 25 * 1024 * 1024);
    assert_eq!(defaults.spool_quota_bytes, 2 * 1024 * 1024 * 1024);
    assert_eq!(defaults.files_lifetime.as_secs(), 600);

    let tuned = config(&[
        ("FASTWA_MAX_MEDIA_BYTES", "1000"),
        ("FASTWA_SPOOL_QUOTA_BYTES", "5000"),
        ("FASTWA_FILES_LIFETIME", "30"),
        ("FASTWA_BASE_URL", "http://worker:3000/"),
    ]);
    assert_eq!(tuned.max_media_bytes, 1000);
    assert_eq!(tuned.spool_quota_bytes, 5000);
    assert_eq!(tuned.files_lifetime.as_secs(), 30);
    assert_eq!(tuned.base_url, "http://worker:3000");
}

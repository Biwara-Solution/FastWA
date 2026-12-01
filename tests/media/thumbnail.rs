use std::time::{Duration, Instant};

use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_core::port::{Spool, SpoolId};
use fastwa_server::spool::FileSpool;
use fastwa_server::thumbnail::{EDGE_PIXELS, ThumbnailError, jpeg_thumbnail};
use fastwa_tests::rig::working_rig;
use image::ImageFormat;
use serde_json::json;

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
    let mut checked = kind.to_vec();
    checked.extend_from_slice(data);
    let mut bytes = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
    bytes.extend_from_slice(&checked);
    bytes.extend_from_slice(&crc32(&checked).to_be_bytes());
    bytes
}

fn header_only_png(width: u32, height: u32) -> Vec<u8> {
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    [
        PNG_SIGNATURE.to_vec(),
        chunk(b"IHDR", &ihdr),
        chunk(b"IDAT", &[0x78, 0x9C, 0x01, 0x00]),
    ]
    .concat()
}

fn picture(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
    let pixels = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([
            u8::try_from(x % 256).unwrap(),
            u8::try_from(y % 256).unwrap(),
            90,
        ])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut bytes, format).unwrap();
    bytes.into_inner()
}

fn spooled(bytes: &[u8]) -> (tempfile::TempDir, FileSpool, SpoolId) {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), 64 * 1024 * 1024);
    let id = spool.create().unwrap();
    spool.append(id, bytes).unwrap();
    spool.finish(id).unwrap();
    (dir, spool, id)
}

#[test]
fn a_60000_by_60000_header_is_refused_before_decoding() {
    let (_dir, spool, id) = spooled(&header_only_png(60_000, 60_000));

    let started = Instant::now();
    let outcome = jpeg_thumbnail(&spool, id);

    assert!(matches!(
        outcome,
        Err(ThumbnailError::TooLarge {
            width: 60_000,
            height: 60_000
        })
    ));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn the_ceiling_is_40_megapixels_inclusive() {
    let (_a, spool, at_limit) = spooled(&header_only_png(8000, 5000));
    let (_b, over_spool, over) = spooled(&header_only_png(8001, 5000));

    assert!(matches!(
        jpeg_thumbnail(&spool, at_limit),
        Err(ThumbnailError::Unreadable)
    ));
    assert!(matches!(
        jpeg_thumbnail(&over_spool, over),
        Err(ThumbnailError::TooLarge { .. })
    ));
}

#[test]
fn png_jpeg_and_gif_become_a_small_jpeg_that_keeps_the_aspect() {
    for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Gif] {
        let (_dir, spool, id) = spooled(&picture(400, 300, format));

        let jpeg = jpeg_thumbnail(&spool, id).unwrap();

        assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF], "{format:?}");
        let small = image::load_from_memory(&jpeg).unwrap();
        assert_eq!(
            (small.width(), small.height()),
            (EDGE_PIXELS, 75),
            "{format:?}"
        );
        assert!(jpeg.len() < 8000, "{format:?} {}", jpeg.len());
    }
}

#[test]
fn bytes_that_only_look_like_an_image_are_unreadable() {
    let mut junk = vec![0xFF, 0xD8, 0xFF, 0xE0];
    junk.resize(500, 0x41);
    let (_dir, spool, id) = spooled(&junk);

    assert!(matches!(
        jpeg_thumbnail(&spool, id),
        Err(ThumbnailError::Unreadable)
    ));
}

fn request(file: &[u8]) -> serde_json::Value {
    json!({
        "session": "alpha",
        "chatId": "628000000000@c.us",
        "file": {"mimetype": "image/png", "data": STANDARD.encode(file)},
    })
}

#[tokio::test]
async fn an_image_is_sent_with_its_thumbnail() {
    let rig = working_rig().await;

    let (status, reply) = rig
        .post(
            "/api/v1/sendImage",
            &request(&picture(400, 300, ImageFormat::Png)),
        )
        .await;

    assert_eq!(status, StatusCode::CREATED, "{reply}");
    let thumbnail = rig.protocol.media()[0].thumbnail.clone().unwrap();
    assert_eq!(&thumbnail[..3], &[0xFF, 0xD8, 0xFF]);
}

#[tokio::test]
async fn an_oversize_image_is_422_and_nothing_is_sent() {
    let rig = working_rig().await;

    let (status, reply) = rig
        .post(
            "/api/v1/sendImage",
            &request(&header_only_png(60_000, 60_000)),
        )
        .await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
    assert!(reply["message"].as_str().unwrap().contains("40 megapixels"));
    assert_eq!(rig.protocol.media().len(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

#[tokio::test]
async fn an_unreadable_image_is_sent_without_a_thumbnail() {
    let rig = working_rig().await;
    let mut junk = vec![0xFF, 0xD8, 0xFF, 0xE0];
    junk.resize(500, 0x41);

    let (status, reply) = rig.post("/api/v1/sendImage", &request(&junk)).await;

    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(rig.protocol.media()[0].thumbnail, None);
}

#[tokio::test]
async fn a_video_or_document_gets_no_thumbnail() {
    let rig = working_rig().await;
    let png = picture(50, 50, ImageFormat::Png);

    let (status, _) = rig.post("/api/v1/sendFile", &request(&png)).await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(rig.protocol.media()[0].thumbnail, None);
}

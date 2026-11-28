use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use fastwa_core::port::{Spool, SpoolError, SpoolId};
use fastwa_server::spool::{CHUNK_BYTES, FileSpool};

const MARKER: &[u8] = b"PLAINTEXT-MARKER-0123456789";
const QUOTA: u64 = 1024 * 1024;

fn marker_file(len: usize) -> Vec<u8> {
    MARKER.iter().copied().cycle().take(len).collect()
}

fn read_all(spool: &FileSpool, id: SpoolId) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    spool.reader_from(id, 0).unwrap().read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn no_plaintext_marker_reaches_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let id = spool.create().unwrap();
    let plain = marker_file(CHUNK_BYTES * 2 + 123);

    for part in plain.chunks(10_000) {
        spool.append(id, part).unwrap();
    }
    assert_eq!(spool.finish(id).unwrap(), plain.len() as u64);

    let files = files_in(dir.path());
    assert_eq!(files.len(), 1);
    assert!(!contains(&fs::read(&files[0]).unwrap(), MARKER));
    assert_eq!(read_all(&spool, id).unwrap(), plain);
}

#[test]
fn a_read_can_start_at_any_offset_and_the_empty_file_reads_empty() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let id = spool.create().unwrap();
    let plain = marker_file(CHUNK_BYTES * 3);
    spool.append(id, &plain).unwrap();
    spool.finish(id).unwrap();
    let offset = CHUNK_BYTES + 5;
    let mut tail = Vec::new();
    spool
        .reader_from(id, offset as u64)
        .unwrap()
        .read_to_end(&mut tail)
        .unwrap();
    assert_eq!(tail, plain[offset..]);

    let empty = spool.create().unwrap();
    assert_eq!(spool.finish(empty).unwrap(), 0);
    assert_eq!(read_all(&spool, empty).unwrap().len(), 0);
}

#[test]
fn a_flipped_byte_fails_the_read() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let id = spool.create().unwrap();
    spool.append(id, &marker_file(CHUNK_BYTES + 10)).unwrap();
    spool.finish(id).unwrap();
    let path = files_in(dir.path()).remove(0);
    let mut bytes = fs::read(&path).unwrap();
    bytes[100] ^= 1;
    fs::write(&path, bytes).unwrap();

    let error = read_all(&spool, id).unwrap_err();

    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn a_truncated_file_fails_the_read() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let id = spool.create().unwrap();
    spool.append(id, &marker_file(CHUNK_BYTES * 2)).unwrap();
    spool.finish(id).unwrap();
    let path = files_in(dir.path()).remove(0);
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len((CHUNK_BYTES + 16) as u64).unwrap();

    assert!(read_all(&spool, id).is_err());
}

#[test]
fn a_full_quota_refuses_and_removal_frees_it() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), 200_000);
    let first = spool.create().unwrap();
    spool.append(first, &marker_file(150_000)).unwrap();
    spool.finish(first).unwrap();
    let second = spool.create().unwrap();

    let refused = spool
        .append(second, &marker_file(150_000))
        .and_then(|()| spool.finish(second).map(drop));

    assert!(matches!(refused, Err(SpoolError::Full)));
    spool.remove(second);
    spool.remove(first);
    assert_eq!(spool.used_bytes(), 0);
    let third = spool.create().unwrap();
    spool.append(third, &marker_file(150_000)).unwrap();
    spool.finish(third).unwrap();
}

#[test]
fn a_reset_discards_what_was_written() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let id = spool.create().unwrap();
    spool.append(id, &marker_file(CHUNK_BYTES * 2)).unwrap();

    spool.reset(id).unwrap();
    spool.append(id, b"second try").unwrap();
    spool.finish(id).unwrap();

    assert_eq!(read_all(&spool, id).unwrap(), b"second try");
}

#[test]
fn a_file_cannot_be_read_before_it_is_finished_or_written_after() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let id = spool.create().unwrap();
    spool.append(id, b"x").unwrap();

    assert!(matches!(
        spool.reader_from(id, 0),
        Err(SpoolError::Unfinished)
    ));
    spool.finish(id).unwrap();
    assert!(matches!(spool.append(id, b"y"), Err(SpoolError::Finished)));
}

#[test]
fn leftovers_are_gone_after_start() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let id = spool.create().unwrap();
    spool.append(id, &marker_file(1000)).unwrap();
    spool.finish(id).unwrap();
    assert_eq!(files_in(dir.path()).len(), 1);

    let restarted = FileSpool::open(dir.path(), QUOTA);

    assert_eq!(files_in(dir.path()).len(), 0);
    assert_eq!(restarted.used_bytes(), 0);
}

#[test]
fn a_kept_file_is_adopted_with_its_key_and_ids_are_not_reused() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let kept = spool.create().unwrap();
    let dropped = spool.create().unwrap();
    for id in [kept, dropped] {
        spool.append(id, &marker_file(1000)).unwrap();
        spool.finish(id).unwrap();
    }
    let key = spool.export_key(kept).unwrap();

    let restarted = FileSpool::open_keeping(dir.path(), QUOTA, &[kept.0]);

    assert_eq!(files_in(dir.path()).len(), 1);
    assert!(matches!(
        restarted.reader_from(kept, 0),
        Err(SpoolError::NotFound)
    ));
    assert!(matches!(
        restarted.adopt(kept, &[0; 32], 999),
        Err(SpoolError::NotFound)
    ));
    restarted.adopt(kept, key.as_slice(), 1000).unwrap();
    restarted.adopt(kept, key.as_slice(), 1000).unwrap();
    assert_eq!(read_all(&restarted, kept).unwrap(), marker_file(1000));
    assert_eq!(restarted.used_bytes(), 1016);
    assert!(restarted.create().unwrap().0 > kept.0);
    restarted.remove(kept);
    assert_eq!(restarted.used_bytes(), 0);
}

#[test]
fn a_kept_file_counts_against_the_quota_from_start_and_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let kept = spool.create().unwrap();
    spool.append(kept, &marker_file(1000)).unwrap();
    spool.finish(kept).unwrap();
    let key = spool.export_key(kept).unwrap();

    let restarted = FileSpool::open_keeping(dir.path(), QUOTA, &[kept.0]);

    assert_eq!(restarted.used_bytes(), 1016);
    restarted.adopt(kept, key.as_slice(), 1000).unwrap();
    assert_eq!(restarted.used_bytes(), 1016);
    restarted.remove(kept);
    assert_eq!(restarted.used_bytes(), 0);
}

#[test]
fn removing_a_kept_file_that_was_never_read_frees_its_quota() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let kept = spool.create().unwrap();
    spool.append(kept, &marker_file(1000)).unwrap();
    spool.finish(kept).unwrap();
    let restarted = FileSpool::open_keeping(dir.path(), QUOTA, &[kept.0]);

    restarted.remove(kept);

    assert_eq!(restarted.used_bytes(), 0);
}

#[test]
fn removing_a_file_that_was_never_adopted_deletes_it_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let id = spool.create().unwrap();
    spool.append(id, b"x").unwrap();
    spool.finish(id).unwrap();
    let restarted = FileSpool::open_keeping(dir.path(), QUOTA, &[id.0]);
    assert_eq!(files_in(dir.path()).len(), 1);

    restarted.remove(id);

    assert_eq!(files_in(dir.path()).len(), 0);
}

#[test]
fn removing_a_file_deletes_it() {
    let dir = tempfile::tempdir().unwrap();
    let spool = FileSpool::open(dir.path(), QUOTA);
    let id = spool.create().unwrap();
    spool.append(id, b"x").unwrap();
    spool.finish(id).unwrap();

    spool.remove(id);

    assert_eq!(files_in(dir.path()).len(), 0);
    assert!(matches!(spool.length(id), Err(SpoolError::NotFound)));
}

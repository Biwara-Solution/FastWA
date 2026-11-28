use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use fastwa_tests::rig::{ADMIN_KEY, Rig, working_rig};
use serde_json::{Value, json};
use tower::ServiceExt;

use fastwa_core::media::{Format, sniff};
use fastwa_core::port::{ConvertError, Converter, Spool, SpoolId};
use fastwa_server::convert::{FfmpegConverter, Launch, is_tmpfs};
use fastwa_server::sandbox::ARGUMENT;
use fastwa_server::spool::FileSpool;
use tempfile::TempDir;

const MARKER: &[u8] = b"PLAINTEXT-MARKER-0123456789";
const SHM: &str = "/dev/shm";

struct Lab {
    _spool_dir: TempDir,
    spool_path: PathBuf,
    scratch: TempDir,
    scripts: TempDir,
    spool: Arc<FileSpool>,
}

fn lab() -> Lab {
    let spool_dir = tempfile::tempdir().unwrap();
    let spool_path = spool_dir.path().to_owned();
    Lab {
        spool: Arc::new(FileSpool::open(&spool_path, 64 * 1024 * 1024)),
        _spool_dir: spool_dir,
        spool_path,
        scratch: tempfile::tempdir_in(SHM).unwrap(),
        scripts: tempfile::tempdir().unwrap(),
    }
}

fn webm(marker_bytes: usize) -> Vec<u8> {
    let mut bytes = vec![0x1A, 0x45, 0xDF, 0xA3];
    bytes.extend(MARKER.iter().copied().cycle().take(marker_bytes));
    bytes
}

impl Lab {
    fn put(&self, bytes: &[u8]) -> SpoolId {
        let id = self.spool.create().unwrap();
        self.spool.append(id, bytes).unwrap();
        self.spool.finish(id).unwrap();
        id
    }

    fn script(&self, body: &str) -> Launch {
        let path = self.scripts.path().join("fake-ffmpeg.sh");
        fs::write(&path, body).unwrap();
        Launch::Direct {
            program: "/bin/sh".into(),
            args: vec![path.into_os_string()],
        }
    }

    fn converter(&self, launch: Launch) -> FfmpegConverter {
        FfmpegConverter::new(self.spool.clone(), launch, self.scratch.path().to_owned())
    }

    fn scratch_entries(&self) -> usize {
        fs::read_dir(self.scratch.path()).unwrap().count()
    }

    fn log(&self) -> PathBuf {
        self.scripts.path().join("log")
    }
}

fn read_all(spool: &FileSpool, id: SpoolId) -> Vec<u8> {
    let mut bytes = Vec::new();
    spool
        .reader_from(id, 0)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

#[tokio::test]
async fn a_conversion_yields_a_new_spool_file_and_clears_the_scratch() {
    let lab = lab();
    let log = lab.log();
    let launch = lab.script(&format!(
        "printf '%s\\n' \"$@\" > {}\ncp in out.mp4\n",
        log.display()
    ));
    let input = lab.put(&webm(5000));

    let output = lab.converter(launch).to_mp4(input).await.unwrap();

    assert_ne!(output, input);
    assert_eq!(read_all(&lab.spool, output), read_all(&lab.spool, input));
    assert_eq!(lab.scratch_entries(), 0);
    let arguments: Vec<String> = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let position = |flag: &str| {
        arguments
            .iter()
            .position(|argument| argument == flag)
            .unwrap()
    };
    assert_eq!(arguments[position("-protocol_whitelist") + 1], "file");
    assert_eq!(arguments[position("-f") + 1], "matroska,webm");
    assert_eq!(arguments[position("-i") + 1], "in");
}

fn mp4_with_ftyp(padding: usize) -> Vec<u8> {
    let mut bytes = vec![0, 0, 0, 0x18];
    bytes.extend_from_slice(b"ftypisom");
    bytes.resize(24 + padding, 0);
    bytes
}

#[tokio::test]
async fn external_mp4_references_are_switched_off_for_the_mp4_family_only() {
    for (bytes, expected) in [(mp4_with_ftyp(100), Some("0")), (webm(100), None)] {
        let lab = lab();
        let log = lab.log();
        let launch = lab.script(&format!(
            "printf '%s\n' \"$@\" > {}
cp in out.mp4
",
            log.display()
        ));
        let input = lab.put(&bytes);

        lab.converter(launch).to_mp4(input).await.unwrap();

        let logged = fs::read_to_string(&log).unwrap();
        let arguments: Vec<&str> = logged.lines().collect();
        let value = arguments
            .iter()
            .position(|argument| *argument == "-enable_drefs")
            .map(|at| arguments[at + 1]);
        assert_eq!(value, expected);
        if value.is_some() {
            let drefs = arguments
                .iter()
                .position(|a| *a == "-enable_drefs")
                .unwrap();
            assert!(drefs < arguments.iter().position(|a| *a == "-i").unwrap());
        }
    }
}

#[tokio::test]
async fn a_timeout_kills_the_child_and_leaves_nothing() {
    let lab = lab();
    let pid_file = lab.scripts.path().join("pid");
    let launch = lab.script(&format!(
        "echo $$ > {}\nexec sleep 30\n",
        pid_file.display()
    ));
    let input = lab.put(&webm(5000));

    let started = std::time::Instant::now();
    let outcome = lab
        .converter(launch)
        .with_limit(Duration::from_millis(400))
        .to_mp4(input)
        .await;

    assert!(matches!(outcome, Err(ConvertError::LimitExceeded)));
    assert!(started.elapsed() < Duration::from_secs(10));
    let pid = fs::read_to_string(&pid_file).unwrap();
    assert!(!Path::new(&format!("/proc/{}", pid.trim())).exists());
    assert_eq!(lab.scratch_entries(), 0);
    assert_eq!(lab.spool.files(), 1);
}

#[tokio::test]
async fn a_failing_ffmpeg_is_refused_and_leaves_nothing() {
    let lab = lab();
    let launch = lab.script("exit 1\n");
    let input = lab.put(&webm(5000));

    let outcome = lab.converter(launch).to_mp4(input).await;

    assert!(matches!(outcome, Err(ConvertError::Unsupported)));
    assert_eq!(lab.scratch_entries(), 0);
    assert_eq!(lab.spool.files(), 1);
}

#[tokio::test]
async fn the_spool_directory_never_holds_plaintext() {
    let lab = lab();
    let launch = lab.script("cp in out.mp4\n");
    let input = lab.put(&webm(200_000));

    let output = lab.converter(launch).to_mp4(input).await.unwrap();

    assert!(
        read_all(&lab.spool, output)
            .windows(MARKER.len())
            .any(|window| window == MARKER)
    );
    for entry in fs::read_dir(&lab.spool_path).unwrap() {
        let bytes = fs::read(entry.unwrap().path()).unwrap();
        assert!(!bytes.windows(MARKER.len()).any(|window| window == MARKER));
    }
    assert_eq!(lab.scratch_entries(), 0);
}

#[tokio::test]
async fn an_input_that_is_not_a_video_container_never_reaches_ffmpeg() {
    let lab = lab();
    let log = lab.log();
    let launch = lab.script(&format!("echo ran > {}\n", log.display()));
    let input = lab.put(&[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4]);

    let outcome = lab.converter(launch).to_mp4(input).await;

    assert!(matches!(outcome, Err(ConvertError::Unsupported)));
    assert!(!log.exists());
}

#[tokio::test]
async fn a_scratch_directory_that_is_not_a_tmpfs_is_refused() {
    let lab = lab();
    let log = lab.log();
    let launch = lab.script(&format!("echo ran > {}\n", log.display()));
    let disk = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    assert!(!is_tmpfs(disk.path()));
    assert!(is_tmpfs(Path::new(SHM)));
    let input = lab.put(&webm(5000));

    let outcome = FfmpegConverter::new(lab.spool.clone(), launch, disk.path().to_owned())
        .to_mp4(input)
        .await;

    assert!(matches!(outcome, Err(ConvertError::Failed(_))));
    assert!(!log.exists());
    assert_eq!(fs::read_dir(disk.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn conversions_run_one_at_a_time() {
    let lab = lab();
    let log = lab.log();
    let launch = lab.script(&format!(
        "echo start >> {0}\nsleep 0.3\ncp in out.mp4\necho end >> {0}\n",
        log.display()
    ));
    let converter = lab.converter(launch);
    let (one, two) = (lab.put(&webm(100)), lab.put(&webm(200)));

    let (first, second) = tokio::join!(converter.to_mp4(one), converter.to_mp4(two));

    first.unwrap();
    second.unwrap();
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "start\nend\nstart\nend\n"
    );
}

fn real_ffmpeg() -> PathBuf {
    PathBuf::from(
        std::env::var("FASTWA_TEST_FFMPEG")
            .expect("set FASTWA_TEST_FFMPEG to an ffmpeg with libvpx and libopenh264"),
    )
}

fn helper() -> PathBuf {
    std::env::var_os("FASTWA_TEST_HELPER").map_or_else(
        || {
            let exe = std::env::current_exe().unwrap();
            exe.parent().unwrap().parent().unwrap().join("fastwa")
        },
        PathBuf::from,
    )
}

fn sandboxed(lab: &Lab) -> FfmpegConverter {
    lab.converter(Launch::Sandboxed {
        ffmpeg: real_ffmpeg(),
        helper: Some(helper()),
    })
}

fn make_webm(dir: &Path) -> Vec<u8> {
    let path = dir.join("sample.webm");
    let status = Command::new(real_ffmpeg())
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=2:size=321x241:rate=15",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=2",
            "-c:v",
            "libvpx",
            "-c:a",
            "libopus",
            "-y",
        ])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    fs::read(path).unwrap()
}

fn ffmpeg_stderr(args: &[&str], file: &Path) -> (bool, String) {
    let output = Command::new(real_ffmpeg())
        .args(["-hide_banner", "-i"])
        .arg(file)
        .args(args)
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[tokio::test]
#[ignore = "needs a real ffmpeg and the fastwa binary; see docs/open-work.md"]
async fn a_webm_becomes_a_playable_mp4_inside_the_sandbox() {
    let lab = lab();
    let input = lab.put(&make_webm(lab.scripts.path()));

    let output = sandboxed(&lab).to_mp4(input).await.unwrap();

    let converted = read_all(&lab.spool, output);
    assert_eq!(sniff(&converted), Some(Format::Mp4));
    let file = lab.scripts.path().join("converted.mp4");
    fs::write(&file, &converted).unwrap();
    let (decodes, report) = ffmpeg_stderr(&["-v", "error", "-f", "null", "-"], &file);
    assert!(decodes, "{report}");
    let (_, info) = ffmpeg_stderr(&[], &file);
    assert!(info.contains("Video: h264"), "{info}");
    assert!(info.contains("Audio: aac"), "{info}");
    assert!(info.contains("320x240"), "{info}");
    assert_eq!(lab.scratch_entries(), 0);
}

#[tokio::test]
#[ignore = "needs a real ffmpeg and the fastwa binary; see docs/open-work.md"]
async fn a_garbage_file_named_as_webm_is_refused_by_ffmpeg() {
    let lab = lab();
    let input = lab.put(&webm(5000));

    let outcome = sandboxed(&lab).to_mp4(input).await;

    assert!(matches!(outcome, Err(ConvertError::Unsupported)));
    assert_eq!(lab.scratch_entries(), 0);
}

fn run_confined(arguments: &[&str]) -> std::process::ExitStatus {
    Command::new(helper())
        .arg(ARGUMENT)
        .arg(real_ffmpeg())
        .args(arguments)
        .status()
        .unwrap()
}

fn run_free(arguments: &[&str]) -> std::process::ExitStatus {
    let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
    Command::new(real_ffmpeg())
        .args(arguments)
        .status()
        .unwrap()
}

#[test]
#[ignore = "needs a real ffmpeg and the fastwa binary; see docs/open-work.md"]
fn the_filter_kills_a_process_that_opens_a_socket() {
    let arguments = [
        "-nostdin",
        "-loglevel",
        "quiet",
        "-i",
        "tcp://127.0.0.1:9",
        "-f",
        "null",
        "-",
    ];

    let confined = run_confined(&arguments);
    let free = run_free(&arguments);

    assert_eq!(confined.signal(), Some(31), "{confined:?}");
    assert_eq!(free.signal(), None, "{free:?}");
    assert!(!free.success());
}

#[test]
#[ignore = "needs a real ffmpeg and the fastwa binary; see docs/open-work.md"]
fn the_memory_limit_stops_a_huge_frame() {
    let arguments = [
        "-nostdin",
        "-loglevel",
        "quiet",
        "-f",
        "lavfi",
        "-i",
        "color=size=12000x12000:rate=1:duration=1",
        "-frames:v",
        "1",
        "-f",
        "null",
        "-",
    ];

    assert!(run_free(&arguments).success());
    assert!(!run_confined(&arguments).success());
}

fn converting_router(rig: &Rig, lab: &Lab, launch: Launch) -> Router {
    let mut state = rig.state.clone();
    state.converter = Arc::new(FfmpegConverter::new(
        state.spool.clone(),
        launch,
        lab.scratch.path().to_owned(),
    ));
    fastwa_server::router(state)
}

async fn send_video(router: &Router, bytes: &[u8], convert: bool) -> (StatusCode, Value) {
    let body = json!({
        "session": "alpha",
        "chatId": "628000000000@c.us",
        "file": {"mimetype": "video/webm", "data": STANDARD.encode(bytes)},
        "convert": convert,
    });
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/sendVideo")
                .header("X-Api-Key", ADMIN_KEY)
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn mp4(len: usize) -> Vec<u8> {
    let mut bytes = vec![0, 0, 0, 0x18];
    bytes.extend_from_slice(b"ftypisom");
    bytes.resize(len, 3);
    bytes
}

#[tokio::test]
async fn a_webm_video_is_converted_before_it_is_sent() {
    let rig = working_rig().await;
    let lab = lab();
    let router = converting_router(&rig, &lab, lab.script("cp in out.mp4\n"));
    let input = webm(3000);

    let (status, reply) = send_video(&router, &input, false).await;

    assert_eq!(status, StatusCode::CREATED, "{reply}");
    let sent = rig.protocol.media();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].mimetype, "video/mp4");
    assert_eq!(sent[0].bytes, input);
    assert_eq!(rig.state.spool.files(), 0);
    assert_eq!(lab.scratch_entries(), 0);
}

#[tokio::test]
async fn an_mp4_is_converted_only_when_asked() {
    let rig = working_rig().await;
    let lab = lab();
    let log = lab.log();
    let router = converting_router(
        &rig,
        &lab,
        lab.script(&format!("echo ran >> {}\ncp in out.mp4\n", log.display())),
    );

    let (status, _) = send_video(&router, &mp4(3000), false).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(!log.exists());

    let (status, _) = send_video(&router, &mp4(3000), true).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(log.exists());
}

#[tokio::test]
async fn a_video_ffmpeg_cannot_read_is_422_and_nothing_is_left() {
    let rig = working_rig().await;
    let lab = lab();
    let router = converting_router(&rig, &lab, lab.script("exit 1\n"));

    let (status, reply) = send_video(&router, &webm(3000), false).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reply}");
    assert_eq!(rig.protocol.media().len(), 0);
    assert_eq!(rig.state.spool.files(), 0);
    assert_eq!(lab.scratch_entries(), 0);
}

#[tokio::test]
async fn a_scratch_directory_that_is_not_a_tmpfs_is_a_server_error_not_a_plaintext_write() {
    let rig = working_rig().await;
    let lab = lab();
    let disk = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let mut state = rig.state.clone();
    state.converter = Arc::new(FfmpegConverter::new(
        state.spool.clone(),
        lab.script("cp in out.mp4\n"),
        disk.path().to_owned(),
    ));

    let (status, _) = send_video(&fastwa_server::router(state), &webm(3000), false).await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(fs::read_dir(disk.path()).unwrap().count(), 0);
    assert_eq!(rig.state.spool.files(), 0);
}

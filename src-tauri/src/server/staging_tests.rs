//! The staging area through the server: what an operator drops in the staging
//! folder, what lands in the library, and what waits in the Staging view.
//!
//! Media is synthesized at test time (ffmpeg encodes the FLAC images), and the
//! scan is driven by calling the pass directly rather than waiting out the
//! 20 second poll.

use super::*;
use crate::staging::test_support::{single_image_entry, tag_flac, touch, track_folder, TempDir};
use axum::body::Body;
use axum::http::{header, Request};
use serde_json::{json, Value};
use tower::ServiceExt;

/// The library without its authority marker, which is not release content.
fn tree(root: &Path) -> Vec<String> {
    crate::staging::test_support::tree(root)
        .into_iter()
        .filter(|path| path != crate::state::library_authority::MARKER_NAME)
        .collect()
}

struct Fixture {
    _dir: TempDir,
    staging: PathBuf,
    music: PathBuf,
    state: ServerState,
    service: Arc<StagingService>,
    app: Router,
}

/// A server as production runs it: library authority on and the music root
/// nominated, so every import is admitted by the same checks it meets live.
fn fixture() -> Fixture {
    fixture_with(true)
}

fn fixture_with(nominated: bool) -> Fixture {
    let dir = TempDir::new();
    let library = dir.join("libraries");
    let music = library.join("music");
    std::fs::create_dir_all(&music).unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut config = ServerConfig::for_tests("https://soundrobe.test");
    config.data_dir = data.clone();
    config.library_root_dir = library.clone();
    config.staging = StagingConfig::from_sources(
        Some(dir.join("staging")),
        None,
        Some("hunter2\nsecond"),
        &library,
    )
    .unwrap();
    let queue = WriteQueue::for_profile(&data, None)
        .unwrap()
        .with_library_authority()
        .unwrap();
    if nominated {
        nominate_server_library(&config, &music.canonicalize().unwrap()).unwrap();
    }
    let state = build_server_state(
        &config,
        ServerLifecycle::default(),
        queue,
        EventBus::default(),
    );
    let service = state.staging.clone().expect("staging configured");
    let app = router_for_state(state.clone(), &config);
    Fixture {
        staging: dir.join("staging").canonicalize().unwrap(),
        music: music.canonicalize().unwrap(),
        _dir: dir,
        state,
        service,
        app,
    }
}

impl Fixture {
    async fn pass(&self) {
        assert!(run_staging_pass(&self.state, &self.service, None).await);
    }

    /// Two polls, the way a finished download is picked up.
    async fn two_polls(&self) {
        self.pass().await;
        self.pass().await;
    }

    async fn command(&self, name: &str, payload: Value) -> (StatusCode, Value) {
        command_on(&self.app, name, payload).await
    }

    async fn items(&self) -> Vec<Value> {
        let (status, body) = self.command("staging:list", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["items"].as_array().unwrap().clone()
    }
}

async fn command_on(app: &Router, name: &str, payload: Value) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/commands/{}", name.replace(':', "%3A")))
                .header(header::ORIGIN, "https://soundrobe.test")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(&payload).unwrap()))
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

fn george_michael(f: &Fixture) -> PathBuf {
    let entry = f.staging.join("George Michael");
    single_image_entry(&entry);
    entry
}

#[tokio::test]
async fn every_staging_command_says_so_when_staging_is_not_configured() {
    let dir = TempDir::new();
    let mut config = ServerConfig::for_tests("https://soundrobe.test");
    config.data_dir = dir.join("data");
    std::fs::create_dir_all(&config.data_dir).unwrap();
    let queue = WriteQueue::for_profile(&config.data_dir, None).unwrap();
    let state = build_server_state(
        &config,
        ServerLifecycle::default(),
        queue,
        EventBus::default(),
    );
    let app = router_for_state(state, &config);
    for (name, payload) in [
        ("staging:list", json!({})),
        ("staging:prepare-now", json!({})),
        ("staging:approve", json!({"id": "x"})),
        ("staging:retry", json!({"id": "x"})),
    ] {
        let (status, body) = command_on(&app, name, payload).await;
        assert_eq!(status, StatusCode::CONFLICT, "{name}");
        assert_eq!(body["error"], "staging is not configured", "{name}");
    }
}

#[tokio::test]
async fn a_dropped_release_is_imported_after_two_polls_with_its_ads_left_behind_and_queued_for_tagging(
) {
    let f = fixture();
    let entry = george_michael(&f);
    // Tagging is busy, so the queued release must wait durably rather than run.
    let _busy = f
        .state
        .operations
        .try_acquire(OperationKind::AutoTag)
        .unwrap();

    f.pass().await;
    assert!(
        f.items().await.is_empty() && entry.exists(),
        "first sight only records the entry; a download may still be growing"
    );
    f.pass().await;

    let dest = f.music.join("George Michael/1987 - Faith");
    let library = tree(&f.music);
    for expected in [
        "George Michael/1987 - Faith/01 - Song 1.flac",
        "George Michael/1987 - Faith/03 - Song 3.flac",
        "George Michael/1987 - Faith/Scans/front.png",
    ] {
        assert!(library.contains(&expected.to_string()), "{library:?}");
    }
    assert!(
        library.iter().all(|path| {
            !path.ends_with(".url") && !path.ends_with(".docx") && !path.contains("必读")
        }),
        "ads stay out of the library: {library:?}"
    );
    assert!(!entry.exists(), "the entry left the inbox");

    let items = f.items().await;
    let [item] = items.as_slice() else {
        panic!("{items:?}")
    };
    assert_eq!(item["entry"], "George Michael");
    assert_eq!(item["status"], "imported");
    assert_eq!(
        item["releases"][0]["destination"],
        dest.to_string_lossy().as_ref()
    );

    let id = item["id"].as_str().unwrap();
    let originals = tree(&f.staging.join("_originals").join(id));
    for kept in [
        "George Michael/1987 - Faith/Faith.flac",
        "George Michael/1987 - Faith/Faith.cue",
        "George Michael/a_xxx.url",
        "George Michael/readme.docx",
        "George Michael/a_必读内容(重要).jpg",
    ] {
        assert!(originals.contains(&kept.to_string()), "{originals:?}");
    }
    assert!(
        !f.staging.join(".work").join(id).exists(),
        "nothing is left in the work dir once the item is settled"
    );
    assert!(
        f.state.worker.is_active(&dest),
        "the imported release is queued for background tagging"
    );
}

#[tokio::test]
async fn a_library_that_was_never_nominated_says_how_to_nominate_it() {
    // The first real run hit exactly this and the Staging view only said
    // "library is not writable".
    let f = fixture_with(false);
    george_michael(&f);
    f.two_polls().await;
    let item = f.items().await.remove(0);
    assert_eq!(item["status"], "failed", "{item}");
    let detail = item["detail"].as_str().unwrap();
    assert!(
        detail.contains("soundrobe-server --nominate-library")
            && detail.contains(f.music.to_str().unwrap()),
        "the operator needs the command and the root to run it on: {detail}"
    );
    assert!(tree(&f.music).is_empty());
    assert_eq!(item["canRetry"], true);
}

#[tokio::test]
async fn disabled_background_tagging_still_imports_but_queues_nothing() {
    let f = fixture();
    george_michael(&f);
    f.state
        .background
        .set_settings(crate::state::background::BackgroundSettings {
            enabled: false,
            ..f.state.background.settings()
        })
        .unwrap();
    f.two_polls().await;
    let dest = f.music.join("George Michael/1987 - Faith");
    assert!(dest.join("01 - Song 1.flac").exists());
    assert!(!f.state.worker.is_active(&dest));
    assert!(f.state.background.runs().is_empty());
}

#[tokio::test]
async fn an_entry_that_changes_between_polls_is_left_alone_until_it_settles() {
    let f = fixture();
    touch(&f.staging.join("Album.rar"), "part one");
    f.pass().await;
    touch(&f.staging.join("Album.rar"), "part one, then part two");
    f.pass().await;
    assert!(f.items().await.is_empty(), "still growing");
    f.pass().await;
    assert_eq!(
        f.items().await.len(),
        1,
        "unchanged across two polls, so it is picked up"
    );
}

#[tokio::test]
async fn a_download_that_stalls_with_a_client_temp_file_is_never_taken_as_finished() {
    // A paused or pre-allocated download stops changing, so size and time alone
    // would call it done and import half an album.
    for temp in [
        "02.flac.part",
        "02.flac.!qB",
        "02.flac.crdownload",
        "02.flac.aria2",
        "02.flac.TMP",
        "02.flac.download",
        "02.flac.opdownload",
    ] {
        let f = fixture();
        let entry = f.staging.join("George Michael/1987 - Faith");
        track_folder(&entry, 1, 16);
        touch(&entry.join(temp), "half");
        for _ in 0..4 {
            f.pass().await;
        }
        assert!(f.items().await.is_empty(), "{temp} is still downloading");
        assert!(entry.exists(), "{temp}");

        std::fs::remove_file(entry.join(temp)).unwrap();
        f.two_polls().await;
        assert_eq!(f.items().await.len(), 1, "{temp} done, so it is picked up");
    }
}

#[tokio::test]
async fn a_single_file_download_still_carrying_its_temp_name_is_left_alone() {
    let f = fixture();
    touch(&f.staging.join("Album.zip.part"), "half");
    for _ in 0..4 {
        f.pass().await;
    }
    assert!(f.items().await.is_empty());
}

#[tokio::test]
async fn the_better_of_two_editions_imports_and_the_other_is_parked_never_deleted() {
    let f = fixture();
    let entry = f.staging.join("George Michael");
    track_folder(&entry.join("1987 - Faith"), 2, 16);
    track_folder(&entry.join("1987 - Faith [24bit]"), 2, 24);
    f.two_polls().await;

    let library = tree(&f.music);
    assert_eq!(
        library,
        [
            "George Michael/1987 - Faith [24bit]/01.flac",
            "George Michael/1987 - Faith [24bit]/02.flac"
        ]
    );
    let items = f.items().await;
    let item = &items[0];
    assert_eq!(item["status"], "imported");
    let id = item["id"].as_str().unwrap();
    let parked = tree(&f.staging.join("_duplicates").join(id));
    assert_eq!(parked, ["1987 - Faith/01.flac", "1987 - Faith/02.flac"]);
    let duplicate = item["releases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|release| release["status"] == "duplicate")
        .expect("the losing edition is reported");
    assert!(duplicate["kept"]
        .as_str()
        .unwrap()
        .ends_with("1987 - Faith [24bit]"));
}

#[tokio::test]
async fn editions_with_different_track_counts_wait_for_approval_and_approving_imports_one() {
    let f = fixture();
    let entry = f.staging.join("George Michael");
    track_folder(&entry.join("1987 - Faith"), 2, 16);
    track_folder(&entry.join("1987 - Faith [SACD]"), 3, 16);
    f.two_polls().await;

    assert!(
        tree(&f.music).is_empty(),
        "nothing imports on a judgment call"
    );
    let items = f.items().await;
    let item = &items[0];
    assert_eq!(item["status"], "review");
    assert_eq!(item["reason"], "duplicate-tracklists-differ");
    let id = item["id"].as_str().unwrap().to_string();
    let review = tree(&f.staging.join("_review").join(&id));
    assert_eq!(review.len(), 5, "{review:?}");

    let (status, body) = f.command("staging:approve", json!({"id": id})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["error"].as_str().unwrap().contains("several"),
        "two releases wait, so the request must name one: {body}"
    );

    let (status, body) = f
        .command(
            "staging:approve",
            json!({"id": id, "folder": "1987 - Faith [SACD]"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        tree(&f.music),
        [
            "George Michael/1987 - Faith [SACD]/01.flac",
            "George Michael/1987 - Faith [SACD]/02.flac",
            "George Michael/1987 - Faith [SACD]/03.flac"
        ]
    );
    let items = f.items().await;
    assert_eq!(
        items[0]["status"], "review",
        "the other edition still waits"
    );
    assert!(f
        .state
        .worker
        .is_active(&f.music.join("George Michael/1987 - Faith [SACD]")));
    let waiting: Vec<_> = items[0]["releases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["canApprove"] == true)
        .collect();
    assert_eq!(waiting.len(), 1);
}

#[tokio::test]
async fn approving_never_merges_into_a_destination_that_exists() {
    let f = fixture();
    // The folder name is taken by a different album, so this is no duplicate.
    let taken = f.music.join("George Michael/1987 - Faith");
    track_folder(&taken, 1, 16);
    tag_flac(&taken.join("01.flac"), &[("ALBUM", "Something Else")]);
    track_folder(&f.staging.join("George Michael/1987 - Faith"), 2, 16);
    f.two_polls().await;

    let items = f.items().await;
    assert_eq!(items[0]["status"], "review");
    assert_eq!(items[0]["reason"], "destination-exists");
    let id = items[0]["id"].as_str().unwrap();
    let (status, body) = f.command("staging:approve", json!({"id": id})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body["error"]
        .as_str()
        .unwrap()
        .contains("destination already exists"));
    assert_eq!(
        tree(&f.music),
        ["George Michael/1987 - Faith/01.flac"],
        "the library is untouched"
    );
    assert_eq!(
        f.items().await[0]["status"],
        "review",
        "and the item still waits"
    );
}

/// Waits for the background pass a command started to settle.
async fn until(f: &Fixture, ready: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..200 {
        if let Some(item) = f.items().await.into_iter().find(|item| ready(item)) {
            return item;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "staging never reached the expected state: {:?}",
        f.items().await
    );
}

#[tokio::test]
async fn prepare_now_picks_up_a_finished_download_without_waiting_for_a_second_poll() {
    let f = fixture();
    george_michael(&f);
    let (status, body) = f.command("staging:prepare-now", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["started"], true);
    let item = until(&f, |item| item["status"] == "imported").await;
    assert_eq!(item["entry"], "George Michael");
    assert!(f
        .music
        .join("George Michael/1987 - Faith/01 - Song 1.flac")
        .exists());
}

#[tokio::test]
async fn retry_runs_a_failed_item_again_and_refuses_one_that_cannot_be_retried() {
    let f = fixture();
    // Not an archive at all, so extraction fails loudly whatever tools exist.
    touch(&f.staging.join("Broken.rar"), "not a rar");
    f.two_polls().await;
    let failed = until(&f, |item| item["status"] == "failed").await;
    assert_eq!(failed["canRetry"], true);
    let id = failed["id"].as_str().unwrap().to_string();
    assert!(f
        .staging
        .join(".work")
        .join(&id)
        .join("Broken.rar")
        .exists());

    let (status, body) = f.command("staging:retry", json!({"id": id})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["queued"], true);
    // The archive is still broken, so the item fails again, with a newer stamp:
    // proof the pipeline ran a second time.
    let again = until(&f, |item| {
        item["status"] == "failed" && item["updatedAt"] != failed["updatedAt"]
    })
    .await;
    assert_eq!(again["id"], failed["id"]);

    let (status, body) = f
        .command("staging:retry", json!({"id": id, "password": "hunter2"}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "a password is for an archive waiting for one: {body}");
    let (status, _) = f.command("staging:retry", json!({"id": "nope"})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let imported = george_michael(&f);
    f.two_polls().await;
    assert!(!imported.exists());
    let done = until(&f, |item| item["status"] == "imported").await;
    let (status, body) = f.command("staging:retry", json!({"id": done["id"]})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

#[test]
fn a_staging_folder_inside_the_library_base_is_a_startup_error() {
    let dir = TempDir::new();
    let library = dir.join("libraries");
    std::fs::create_dir_all(library.join("music")).unwrap();
    let inside = StagingConfig::from_sources(Some(library.join("staging")), None, None, &library)
        .unwrap_err()
        .to_string();
    assert!(inside.contains("must not overlap"), "{inside}");
    // The library mounted under the staging folder would be scanned as inbox.
    let around = StagingConfig::from_sources(Some(dir.path().to_path_buf()), None, None, &library)
        .unwrap_err()
        .to_string();
    assert!(around.contains("must not overlap"), "{around}");
}

#[test]
fn the_target_defaults_to_the_only_root_and_must_be_named_when_there_are_several() {
    let dir = TempDir::new();
    let library = dir.join("libraries");
    std::fs::create_dir_all(library.join("music")).unwrap();
    let staging = dir.join("staging");
    let only = StagingConfig::from_sources(Some(staging.clone()), None, None, &library)
        .unwrap()
        .unwrap();
    assert!(only.target.ends_with("music"));

    std::fs::create_dir_all(library.join("classical")).unwrap();
    let ambiguous = StagingConfig::from_sources(Some(staging.clone()), None, None, &library)
        .unwrap_err()
        .to_string();
    assert!(
        ambiguous.contains("SOUNDROBE_STAGING_TARGET is required")
            && ambiguous.contains("classical, music"),
        "{ambiguous}"
    );
    let named =
        StagingConfig::from_sources(Some(staging.clone()), Some("classical"), None, &library)
            .unwrap()
            .unwrap();
    assert!(named.target.ends_with("classical"));
    let unknown = StagingConfig::from_sources(Some(staging), Some("jazz"), None, &library)
        .unwrap_err()
        .to_string();
    assert!(unknown.contains("is not a library root"), "{unknown}");
    assert!(
        StagingConfig::from_sources(None, None, None, &library)
            .unwrap()
            .is_none(),
        "unset means the feature is off"
    );
}

#[tokio::test]
async fn configured_passwords_never_reach_the_renderer_or_the_debug_output() {
    let f = fixture();
    touch(&f.staging.join("Locked.rar"), "Rar!");
    f.two_polls().await;
    let (_, body) = f.command("staging:list", json!({})).await;
    let text = body.to_string();
    assert!(
        !text.contains("hunter2") && !text.contains("second"),
        "{text}"
    );
    let debug = format!("{:?}", f.service.config());
    assert!(!debug.contains("hunter2"), "{debug}");
}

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
    fixture_importing(nominated, true)
}

/// `auto_import` off is the default a real server starts with: every release
/// waits for a person, duplicates included.
fn fixture_importing(nominated: bool, auto_import: bool) -> Fixture {
    fixture_serving(nominated, auto_import, false)
}

/// `single_library` serves only `music` as `SOUNDROBE_LIBRARY_DIR` does, with
/// the staging folder beside it rather than beside a base of libraries.
fn fixture_serving(nominated: bool, auto_import: bool, single_library: bool) -> Fixture {
    fixture_starting_from(nominated, auto_import, single_library, |_| ())
}

/// `prepare` fills the folder, with its `data` and `staging`, before the
/// server starts.
fn fixture_starting_from(
    nominated: bool,
    auto_import: bool,
    single_library: bool,
    prepare: impl FnOnce(&TempDir),
) -> Fixture {
    let dir = TempDir::new();
    let library = dir.join("libraries");
    let music = library.join("music");
    std::fs::create_dir_all(&music).unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    prepare(&dir);
    let mut config = ServerConfig::for_tests("https://soundrobe.test");
    config.data_dir = data.clone();
    config.library_root_dir = library.clone();
    let source = if single_library {
        config.library_dir = Some(music.clone());
        LibrarySource::Only(&music)
    } else {
        LibrarySource::Each(&library)
    };
    config.staging = StagingConfig::from_sources(
        Some(if single_library {
            library.join("incoming")
        } else {
            dir.join("staging")
        }),
        None,
        Some(if auto_import { "true" } else { "false" }),
        source,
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
        staging: config
            .staging
            .as_ref()
            .map(|staging| staging.dir.clone())
            .unwrap(),
        music: music.canonicalize().unwrap(),
        _dir: dir,
        state,
        service,
        app,
    }
}

impl Fixture {
    /// Where raw downloads are dropped.
    fn inbox(&self) -> PathBuf {
        self.staging.join("_inbox")
    }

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
    let entry = f.inbox().join("George Michael");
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
        ("staging:remove-copies", json!({"id": "x"})),
        ("staging:remove-duplicate", json!({"id": "x"})),
        ("staging:keep-both", json!({"id": "x"})),
        ("staging:keep-this", json!({"id": "x"})),
        (
            "staging:set-artist",
            json!({"id": "x", "artist": "Some Band"}),
        ),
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
    let originals = tree(&f.staging.join(".originals").join(id));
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
    touch(&f.inbox().join("Album.rar"), "part one");
    f.pass().await;
    touch(&f.inbox().join("Album.rar"), "part one, then part two");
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
        let entry = f.inbox().join("George Michael/1987 - Faith");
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
    touch(&f.inbox().join("Album.zip.part"), "half");
    for _ in 0..4 {
        f.pass().await;
    }
    assert!(f.items().await.is_empty());
}

#[tokio::test]
async fn the_better_of_two_editions_imports_and_the_other_is_parked_never_deleted() {
    let f = fixture();
    let entry = f.inbox().join("George Michael");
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
    let parked = tree(&f.staging.join(".duplicates").join(id));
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
    let entry = f.inbox().join("George Michael");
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
    let review = tree(&f.staging.join("George Michael"));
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
    track_folder(&f.inbox().join("George Michael/1987 - Faith"), 2, 16);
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

#[tokio::test]
async fn a_release_with_a_copy_waits_for_remove_copies_which_moves_the_copy_aside_and_imports_the_rest(
) {
    let f = fixture();
    let album = f.inbox().join("George Michael/1987 - Faith");
    track_folder(&album, 2, 16);
    std::fs::copy(album.join("02.flac"), album.join("02 - Copy.flac")).unwrap();
    f.two_polls().await;

    assert!(
        tree(&f.music).is_empty(),
        "auto import must not take a copy as a track"
    );
    let items = f.items().await;
    assert_eq!(
        items[0]["releases"][0]["reason"], "duplicate-tracks",
        "{items:?}"
    );
    let id = items[0]["id"].as_str().unwrap().to_string();

    let (status, body) = f.command("staging:remove-copies", json!({"id": id})).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["removed"], json!(["02 - Copy.flac"]));
    assert_eq!(body["status"], "imported", "{body}");
    assert_eq!(
        tree(&f.music),
        [
            "George Michael/1987 - Faith/01.flac",
            "George Michael/1987 - Faith/02.flac"
        ]
    );
    let aside = tree(&f.staging.join(".duplicates").join(&id));
    assert_eq!(aside.len(), 1, "{aside:?}");
    assert!(aside[0].ends_with("02 - Copy.flac"));

    let (status, body) = f.command("staging:remove-copies", json!({"id": id})).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "nothing is left to remove: {body}"
    );
    let (status, _) = f
        .command("staging:remove-copies", json!({"id": id, "extra": 1}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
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
    touch(&f.inbox().join("Broken.rar"), "not a rar");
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
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a password is for an archive waiting for one: {body}"
    );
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
    let inside = StagingConfig::from_sources(Some(library.join("staging")), None, None, LibrarySource::Each(&library))
        .unwrap_err()
        .to_string();
    assert!(
        inside.contains("must not overlap SOUNDROBE_LIBRARY_ROOT_DIR"),
        "{inside}"
    );
    // The library mounted under the staging folder would be scanned as inbox.
    let around = StagingConfig::from_sources(Some(dir.path().to_path_buf()), None, None, LibrarySource::Each(&library))
        .unwrap_err()
        .to_string();
    assert!(around.contains("must not overlap"), "{around}");
}

#[test]
fn staging_beside_a_single_library_is_allowed_but_inside_or_around_it_is_refused() {
    // Why it matters: with one library served, its neighbours are not
    // libraries, so a staging folder next to it is safe; one inside it would be
    // scanned as music, and one around it would hold the library as inbox.
    let dir = TempDir::new();
    let music = dir.join("Library");
    std::fs::create_dir_all(music.join("Artist/Album")).unwrap();
    let only = LibrarySource::Only(&music);

    let beside = StagingConfig::from_sources(Some(dir.join("staging")), None, None, only)
        .unwrap()
        .unwrap();
    assert_eq!(beside.target, music.canonicalize().unwrap());
    let inside = StagingConfig::from_sources(Some(music.join("staging")), None, None, only)
        .unwrap_err()
        .to_string();
    assert!(
        inside.contains("must not overlap SOUNDROBE_LIBRARY_DIR"),
        "{inside}"
    );
    let around = StagingConfig::from_sources(Some(dir.path().to_path_buf()), None, None, only)
        .unwrap_err()
        .to_string();
    assert!(
        around.contains("must not overlap SOUNDROBE_LIBRARY_DIR"),
        "{around}"
    );
    // Among a base of libraries the same neighbour is a library of its own.
    let base = StagingConfig::from_sources(
        Some(dir.join("staging")),
        None,
        None,
        LibrarySource::Each(dir.path()),
    )
    .unwrap_err()
    .to_string();
    assert!(base.contains("SOUNDROBE_LIBRARY_ROOT_DIR"), "{base}");
}

#[tokio::test]
async fn staging_beside_a_single_library_starts_up_and_imports_into_it() {
    let f = fixture_serving(true, true, true);
    assert!(f.state.libraries.is_ok());
    single_image_entry(&f.inbox().join("George Michael"));
    f.two_polls().await;

    assert!(tree(&f.music).contains(&"George Michael/1987 - Faith/01 - Song 1.flac".to_string()));
    assert_eq!(f.items().await[0]["status"], "imported");
}

#[test]
fn the_inbox_is_made_and_a_link_or_file_in_its_place_is_a_startup_error() {
    let dir = TempDir::new();
    let library = dir.join("libraries");
    std::fs::create_dir_all(library.join("music")).unwrap();
    let source = LibrarySource::Each(&library);
    let staging = dir.join("staging");
    StagingConfig::from_sources(Some(staging.clone()), None, None, source).unwrap();
    assert!(staging.join("_inbox").is_dir(), "downloads have a place to go");

    // The pipeline moves what it prepares, so a link could lead it elsewhere.
    let elsewhere = dir.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let linked = dir.join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(&elsewhere, linked.join("_inbox")).unwrap();
    let refused = StagingConfig::from_sources(Some(linked), None, None, source)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("_inbox"), "{refused}");

    let filed = dir.join("filed");
    touch(&filed.join("_inbox"), "a file");
    let refused = StagingConfig::from_sources(Some(filed), None, None, source)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("_inbox"), "{refused}");
}

#[tokio::test]
async fn set_artist_files_a_release_that_has_none_and_refuses_what_it_cannot_do() {
    let f = fixture_importing(true, false);
    track_folder(&f.inbox().join("Mystery Album"), 2, 16);
    f.two_polls().await;
    let (id, release) = release_in(&f, "Mystery Album").await;
    assert_eq!(release["reason"], "no-artist", "{release}");

    let (status, body) = f
        .command("staging:set-artist", json!({"id": id, "artist": " "}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, _) = f
        .command("staging:set-artist", json!({"id": id}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an artist is required");
    let (status, _) = f
        .command(
            "staging:set-artist",
            json!({"id": id, "artist": "Some Band", "extra": 1}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = f
        .command(
            "staging:set-artist",
            json!({"id": id, "artist": "Some Band"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reason"], "ready-to-import", "{body}");
    assert_eq!(
        tree(&f.staging.join("Some Band")),
        ["Mystery Album/01.flac", "Mystery Album/02.flac"]
    );
    let (status, body) = f.command("staging:approve", json!({"id": id})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(tree(&f.music).contains(&"Some Band/Mystery Album/01.flac".to_string()));
}

#[test]
fn the_target_defaults_to_the_only_root_and_must_be_named_when_there_are_several() {
    let dir = TempDir::new();
    let library = dir.join("libraries");
    std::fs::create_dir_all(library.join("music")).unwrap();
    let staging = dir.join("staging");
    let only = StagingConfig::from_sources(Some(staging.clone()), None, None, LibrarySource::Each(&library))
        .unwrap()
        .unwrap();
    assert!(only.target.ends_with("music"));

    std::fs::create_dir_all(library.join("classical")).unwrap();
    let ambiguous = StagingConfig::from_sources(Some(staging.clone()), None, None, LibrarySource::Each(&library))
        .unwrap_err()
        .to_string();
    assert!(
        ambiguous.contains("SOUNDROBE_STAGING_TARGET is required")
            && ambiguous.contains("classical, music"),
        "{ambiguous}"
    );
    let named =
        StagingConfig::from_sources(Some(staging.clone()), Some("classical"), None, LibrarySource::Each(&library))
            .unwrap()
            .unwrap();
    assert!(named.target.ends_with("classical"));
    let unknown = StagingConfig::from_sources(Some(staging), Some("jazz"), None, LibrarySource::Each(&library))
        .unwrap_err()
        .to_string();
    assert!(unknown.contains("is not a library root"), "{unknown}");
    assert!(
        StagingConfig::from_sources(None, None, None, LibrarySource::Each(&library))
            .unwrap()
            .is_none(),
        "unset means the feature is off"
    );
}

#[test]
fn auto_import_is_off_unless_explicitly_turned_on() {
    let dir = TempDir::new();
    let library = dir.join("libraries");
    std::fs::create_dir_all(library.join("music")).unwrap();
    let staging = dir.join("staging");
    let with = |value| StagingConfig::from_sources(Some(staging.clone()), None, value, LibrarySource::Each(&library));
    assert!(!with(None).unwrap().unwrap().auto_import);
    assert!(!with(Some("false")).unwrap().unwrap().auto_import);
    assert!(with(Some("true")).unwrap().unwrap().auto_import);
    // A typo must not silently import everything, nor silently hold it.
    let typo = with(Some("ture")).unwrap_err().to_string();
    assert!(typo.contains("SOUNDROBE_STAGING_AUTO_IMPORT"), "{typo}");
}

/// The release with this folder: its item id and its row.
async fn release_in(f: &Fixture, folder: &str) -> (String, Value) {
    for item in f.items().await {
        for release in item["releases"].as_array().unwrap() {
            if release["folder"] == folder {
                return (item["id"].as_str().unwrap().to_string(), release.clone());
            }
        }
    }
    panic!("no release {folder}");
}

/// An album waiting for approval and a byte copy of it dropped afterwards,
/// which waits as its duplicate. Returns the copy's item id and row, and the
/// original's.
async fn an_album_and_its_duplicate(f: &Fixture) -> ((String, Value), (String, Value)) {
    track_folder(&f.inbox().join("George Michael/1987 - Faith"), 2, 16);
    f.two_polls().await;
    let (_, original) = release_in(f, "1987 - Faith").await;
    let parked = PathBuf::from(original["path"].as_str().unwrap());
    let copy = f.inbox().join("George Michael/Faith (another rip)");
    std::fs::create_dir_all(&copy).unwrap();
    for file in ["01.flac", "02.flac"] {
        std::fs::copy(parked.join(file), copy.join(file)).unwrap();
    }
    f.two_polls().await;
    (
        release_in(f, "Faith (another rip)").await,
        release_in(f, "1987 - Faith").await,
    )
}

#[tokio::test]
async fn a_duplicate_waits_for_the_operator_who_sets_it_aside_with_remove_duplicate() {
    let f = fixture_importing(true, false);
    let ((id, copy), (_, original)) = an_album_and_its_duplicate(&f).await;
    assert_eq!(copy["reason"], "duplicate-release", "{copy}");
    assert_eq!(copy["kept"], original["path"]);
    assert!(
        !f.staging.join(".duplicates").exists(),
        "nothing moved on its own"
    );
    let name = copy["name"].as_str().unwrap();

    let (status, body) = f
        .command(
            "staging:remove-duplicate",
            json!({"id": id, "folder": name}),
        )
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "duplicate", "{body}");
    assert_eq!(body["kept"], original["path"]);
    assert_eq!(
        tree(&f.staging.join(".duplicates").join(&id).join(name)),
        ["01.flac", "02.flac"]
    );
    assert!(tree(&f.music).is_empty(), "nothing was imported");

    let (status, body) = f
        .command(
            "staging:remove-duplicate",
            json!({"id": id, "folder": name}),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "it no longer waits as a duplicate: {body}"
    );
    let (status, _) = f
        .command("staging:remove-duplicate", json!({"id": id, "extra": 1}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn keep_both_makes_a_flagged_release_ready_to_import() {
    let f = fixture_importing(true, false);
    let ((id, copy), _) = an_album_and_its_duplicate(&f).await;
    let name = copy["name"].as_str().unwrap();

    let (status, body) = f
        .command("staging:keep-both", json!({"id": id, "folder": name}))
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reason"], "ready-to-import", "{body}");
    let (_, row) = release_in(&f, "Faith (another rip)").await;
    assert_eq!(row["canApprove"], true, "{row}");
    let (status, body) = f
        .command("staging:keep-both", json!({"id": id, "folder": name}))
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "it is no duplicate any more: {body}"
    );
}

#[tokio::test]
async fn keep_this_swaps_the_copy_that_stays_and_is_refused_for_a_library_album() {
    let f = fixture_importing(true, false);
    let ((id, copy), (original_id, _)) = an_album_and_its_duplicate(&f).await;
    let name = copy["name"].as_str().unwrap();

    let (status, body) = f
        .command("staging:keep-this", json!({"id": id, "folder": name}))
        .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reason"], "ready-to-import", "{body}");
    let (_, chosen) = release_in(&f, "Faith (another rip)").await;
    let (_, former) = release_in(&f, "1987 - Faith").await;
    assert_eq!(former["reason"], "duplicate-release", "{former}");
    assert_eq!(former["kept"], chosen["path"]);

    // Approving the copy that stays imports it; the other one can then only
    // wait on the library album, where replacing is the upgrade review's job.
    let (status, _) = f
        .command("staging:approve", json!({"id": id, "folder": name}))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, former) = release_in(&f, "1987 - Faith").await;
    assert_eq!(
        former["kept"],
        f.music
            .join("George Michael/Faith (another rip)")
            .to_string_lossy()
            .as_ref()
    );
    let (status, body) = f
        .command(
            "staging:keep-this",
            json!({"id": original_id, "folder": former["name"]}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("library album"),
        "{body}"
    );
}

#[tokio::test]
async fn state_files_that_were_reset_or_cannot_be_used_are_reported_to_the_browser() {
    // Why it matters: tagging that is off, a list that started over and names
    // that are not kept look like nothing happened unless the page says so.
    let f = fixture_starting_from(true, false, false, |dir| {
        for name in [
            "background-tagging.json",
            "staging.json",
            "artist-aliases.json",
        ] {
            std::fs::write(dir.join("data").join(name), "{ \"secret\"").unwrap();
        }
        std::fs::write(dir.join("data").join("config.yaml"), b"# secret \xd6\xdc\n").unwrap();
    });

    let (status, body) = f.command("state:notices", json!({})).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    let told: Vec<_> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|notice| (notice["file"].clone(), notice["problem"].clone()))
        .collect();
    assert_eq!(
        told,
        [
            (json!("background-tagging"), json!("set-aside")),
            (json!("staging"), json!("set-aside")),
            (json!("artist-aliases"), json!("held")),
            (json!("config"), json!("held")),
        ]
    );
    assert!(!body.to_string().contains("secret"), "{body}");
    let (status, _) = f.command("state:notices", json!({"extra": 1})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let healthy = fixture();
    let (_, body) = healthy.command("state:notices", json!({})).await;
    assert_eq!(body, json!([]));
}

#[tokio::test]
async fn staging_commands_are_refused_while_the_ledger_is_held() {
    // A folder at the ledger's path cannot be read or set aside, so it is held.
    let f = fixture_starting_from(true, true, false, |dir| {
        std::fs::create_dir(dir.join("data").join("staging.json")).unwrap();
        track_folder(
            &dir.join("staging")
                .join("George Michael")
                .join("1987 - Faith"),
            2,
            16,
        );
    });
    f.two_polls().await;

    let items = f.items().await;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["reason"], "recovered");
    assert_eq!(items[0]["canRetry"], false);
    let id = items[0]["id"].as_str().unwrap();
    for (name, payload) in [
        ("staging:prepare-now", json!({})),
        ("staging:retry", json!({"id": id})),
        ("staging:approve", json!({"id": id})),
    ] {
        let (status, body) = f.command(name, payload).await;
        assert_eq!(status, StatusCode::CONFLICT, "{name}: {body}");
        let error = body["error"].as_str().unwrap();
        assert!(error.contains("staging is paused"), "{name}: {error}");
    }
    assert!(tree(&f.music).is_empty());
}

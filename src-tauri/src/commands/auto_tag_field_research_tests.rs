use super::research::{
    compare_recording_releases, rank_recording_releases, verified_year, YearAnchor,
};
use serde_json::json;

#[test]
fn unbound_recording_can_compare_new_official_issues_without_assigning_an_edition() {
    let mut releases = vec![
        json!({"id":"03097492-0a5c-4ef7-bf4c-21d7597fa686","status":"Official","alreadyConsidered":true}),
        json!({"id":"391dfeab-92bd-4436-8d43-f01f39956371","status":"Bootleg","alreadyConsidered":false}),
        json!({"id":"b0bac73b-a969-42bf-9397-5d5444b82095","status":"Official","alreadyConsidered":false}),
        json!({"id":"not-a-catalog-id","status":"Official","alreadyConsidered":false}),
    ];
    assert_eq!(
        compare_recording_releases(&mut releases),
        [
            "b0bac73b-a969-42bf-9397-5d5444b82095",
            "03097492-0a5c-4ef7-bf4c-21d7597fa686",
        ]
    );
}

#[test]
fn recording_browse_surfaces_new_digital_issue_and_a_reversed_physical_program() {
    let layout =
        |order: [(&str, u32); 2]| {
            order.into_iter().enumerate()
        .map(|(i, (format, tracks))| json!({"position":i + 1,"format":format,"tracks":tracks}))
        .collect::<Vec<_>>()
        };
    let release = |id, date, layout| {
        json!({
            "id":id,"title":"Album (Deluxe Edition)","date":date,
            "status":"Official","mediaLayout":layout
        })
    };
    let mut releases = vec![
        release(
            "rejected",
            "2007",
            json!([{"position":1,"format":"Digital Media","tracks":19}]),
        ),
        release(
            "physical1",
            "2007",
            json!(layout([("CD", 19), ("DVD-Video", 12)])),
        ),
        release(
            "physical2",
            "2007",
            json!(layout([("DVD-Video", 12), ("CD", 19)])),
        ),
        release(
            "unrelated",
            "2009",
            json!([{"position":1,"format":"Digital Media","tracks":19}]),
        ),
        release(
            "novel",
            "2007-04-20",
            json!([{"position":1,"format":"Digital Media","tracks":19}]),
        ),
    ];
    releases[0]["alreadyConsidered"] = json!(true);
    for row in &mut releases[1..] {
        row["alreadyConsidered"] = json!(false);
    }
    let preferred = rank_recording_releases(&mut releases, "album deluxe edition", "2007");
    assert_eq!(releases[0]["id"], "novel");
    assert_eq!(preferred, ["novel", "physical1", "physical2"]);
}

#[test]
fn a_new_issue_must_bind_the_same_recording_and_complete_digital_program() {
    let anchor = YearAnchor {
        file_name: "song.flac".into(),
        binding: "file-digest".into(),
        artist: "Lead".into(),
        edition: "album deluxe edition".into(),
        title: "Song".into(),
        credits: vec!["Lead".into(), "Guest".into()],
        group: "7f85f560-ac88-4819-a66d-7d96ed286b16".into(),
        recording: "884fb430-b8c9-4b28-bc0c-ebdf0120c157".into(),
        year: "2007".into(),
        track: 5,
        disc: 1,
        duration_ms: 198240,
        retail_source: "https://music.apple.com/us/album/123?i=456".into(),
    };
    let release = json!({
        "id":"b81afb3f-790d-4aec-b9de-77c12920cdad",
        "release-group":{"id":anchor.group}, "title":"Album (Deluxe Edition)",
        "date":"2007-04-20","status":"Official","artist-credit":[{"name":"Lead"}],
        "media":[{"position":1,"format":"Digital Media","track-count":1,"tracks":[{
            "title":"Song","position":5,"length":198240,"recording":{"id":anchor.recording},
            "artist-credit":[{"name":"Lead"},{"name":"Guest"}]
        }]}]
    });
    let id = release["id"].as_str().unwrap();
    assert!(verified_year(&anchor, &release, id, 0));
    assert!(!verified_year(&anchor, &release, id, 1));
    assert!(!verified_year(&anchor, &release, "forged", 0));
    for (key, value) in [
        ("/date", json!("2008-01-01")),
        ("/release-group/id", json!("a-different-group")),
        ("/media/0/format", json!("CD")),
        ("/media/0/position", json!(2)),
        ("/media/0/track-count", json!(2)),
        ("/media/0/tracks/0/position", json!(7)),
        (
            "/media/0/tracks/0/recording/id",
            json!("a-different-recording"),
        ),
    ] {
        let mut changed = release.clone();
        *changed.pointer_mut(key).unwrap() = value;
        assert!(!verified_year(&anchor, &changed, id, 0), "{key}");
    }
    let mut duplicate = release.clone();
    let second_row = duplicate["media"][0]["tracks"][0].clone();
    duplicate["media"][0]["tracks"]
        .as_array_mut()
        .unwrap()
        .push(second_row);
    duplicate["media"][0]["track-count"] = json!(2);
    assert!(!verified_year(&anchor, &duplicate, id, 0));
}

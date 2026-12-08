use super::*;

#[test]
fn verified_named_remix_uses_the_upload_year_only_for_the_matching_version() {
    let url = "https://soundcloud.com/theweeknd/drunk-in-love-the-weeknd-remix";
    let mut sound = json!({"kind":"track","id":135067662,"permalink_url":url,
        "title":"Drunk In Love (The Weeknd Remix)","user_id":42,"duration":209189,
        "user":{"id":42,"verified":true,"username":"The Weeknd"},
        "created_at":"2014-02-16T04:54:49Z","display_date":"2014-02-16T04:54:49Z"});
    let read = |data: &Value| {
        let body = format!(
            "<script>window.__sc_hydration = {};</script>",
            json!([{"hydratable":"sound","data":data}])
        );
        upload(
            &body,
            url,
            "Drunk in Love (The Weeknd Remix)",
            "the weeknd",
            209.215,
        )
    };
    assert_eq!(read(&sound).unwrap().0, "2014");
    sound["created_at"] = json!("2016-05-03T10:20:00Z");
    sound["display_date"] = sound["created_at"].clone();
    assert_eq!(read(&sound).unwrap().0, "2016");
    for (key, value) in [
        ("user_id", json!(9)),
        ("duration", json!(218000)),
        ("title", json!("Drunk in Love (Club Mix)")),
        ("permalink_url", json!("https://example.com")),
        (
            "user",
            json!({"id":42,"verified":false,"username":"The Weeknd"}),
        ),
    ] {
        let mut other = sound.clone();
        other[key] = value;
        assert!(
            read(&other).is_none(),
            "conflicting {key} must hold the upload"
        );
    }
}

#[test]
fn archived_single_reads_release_genre_and_requires_one_matching_song() {
    let art = "https://web.archive.org/web/20110509061155im_/http://a4.mzstatic.com/us/cover.jpg";
    let body = format!(
        r#"<div id="title"><h1>God Bless the USA - Single</h1></div>
        <p>Artist genre: R&amp;B/Soul</p><div class="track-list album music"><table class="tracklist-table"><tbody>
        <tr class="song" preview-artist="Beyoncé" preview-title="God Bless the USA" preview-album="God Bless the USA - Single">
        <td class="time" sort-value="164867"></td></tr></tbody></table></div>
        <div id="left-stack"><div class="lockup product album music">
        <img width="170" class="artwork" src="{art}" alt="God Bless the USA - Single, Beyoncé">
        <ul><li class="genre"><a href="/genre/music-pop/id14">Pop</a>, <a href="/genre/music/id34">Music</a></li></ul></div></div>"#
    );
    let read = |html: &str| {
        archived_single(
            html,
            "God Bless The USA",
            "Beyoncé",
            171.012,
            "20110509061155",
        )
    };
    assert_eq!(read(&body).unwrap().0, "Pop");
    assert_eq!(read(&body.replace(">Pop<", ">Jazz<")).unwrap().0, "Jazz");
    assert!(read(&body.replace(
        "preview-artist=\"Beyoncé\"",
        "preview-artist=\"Lee Greenwood\""
    ))
    .is_none());
    assert!(read(&body.replace("</tbody>", "<tr class='song'></tr></tbody>")).is_none());
    assert!(read(&body.replace("164867", "140000")).is_none());
    assert!(read(&body.replace("a4.mzstatic.com", "example.org")).is_none());
}

#[test]
fn a_remixer_upload_is_bound_to_the_original_artist_through_the_same_recording() {
    let url = "https://soundcloud.com/remixer/song-remix";
    let id = uuid::Uuid::from_u128(1);
    let page = json!({"resource":url,"relations":[{"type":"streaming","direction":"backward","recording":{"id":id.to_string()}}]});
    assert_eq!(
        linked_recording(page.to_string().as_bytes(), url, None),
        Some(id)
    );
    assert_eq!(
        linked_recording(page.to_string().as_bytes(), url, Some(&id.to_string())),
        Some(id)
    );
    assert!(linked_recording(
        page.to_string().as_bytes(),
        url,
        Some(&uuid::Uuid::from_u128(2).to_string())
    )
    .is_none());
    let mut ambiguous = page.clone();
    ambiguous["relations"].as_array_mut().unwrap().push(json!({
        "type":"streaming","direction":"backward","recording":{"id":uuid::Uuid::from_u128(2).to_string()}}));
    assert!(linked_recording(ambiguous.to_string().as_bytes(), url, None).is_none());
    let recording = json!({"id":id.to_string(),"title":"Example","length":200000,"artist-credit":[{"name":"Remixer"}],
        "relations":[{"type":"streaming","url":{"resource":url}},{"type":"remix","direction":"forward",
        "recording":{"title":"Example","artist-credit":[{"name":"Original Artist"}]}}]});
    let accepts = |r: &Value| {
        binds_original(
            r.to_string().as_bytes(),
            id,
            url,
            "Example",
            "Original Artist",
            "Remixer",
            200.,
        )
    };
    assert!(accepts(&recording));
    let mut other = recording.clone();
    other["relations"][1]["recording"]["artist-credit"][0]["name"] = json!("Namesake");
    assert!(!accepts(&other));
    let mut reverse = recording.clone();
    reverse["relations"][1]["direction"] = json!("backward");
    assert!(!accepts(&reverse));
    let mut different_upload = recording;
    different_upload["relations"][0]["url"]["resource"] =
        json!("https://soundcloud.com/remixer/other");
    assert!(!accepts(&different_upload));
}

#[test]
fn archive_index_must_identify_the_requested_storefront_product() {
    let prefix = "/us/album/example-single/id";
    let capture_for = |original: &str| {
        capture(
            json!([["timestamp", "original"], ["20110509061155", original]])
                .to_string()
                .as_bytes(),
            prefix,
        )
    };
    assert!(capture_for("http://itunes.apple.com:80/us/album/example-single/id12").is_some());
    for original in [
        "https://other.test/us/album/example-single/id12",
        "https://itunes.apple.com/us/album/other-single/id12",
        "https://itunes.apple.com/us/album/example-single/id12?other=13",
        "https://itunes.apple.com/us/album/example-single/id12/track",
    ] {
        assert!(capture_for(original).is_none());
    }
}

#[test]
fn archive_can_redirect_only_to_another_capture_of_the_same_catalogue_artwork() {
    let original =
        "https://web.archive.org/web/20110509061155im_/http://a4.mzstatic.com/us/cover.jpg";
    let next = original.replace("20110509061155", "20110721191245");
    let permits =
        |from: &str, to: &str| art_redirect(&Url::parse(from).unwrap(), &Url::parse(to).unwrap());
    assert!(permits(original, &next));
    for bad in [
        next.replace("cover.jpg", "other.jpg"),
        next.replace("mzstatic.com", "example.org"),
        next.replace("web.archive.org", "elsewhere.test"),
        next.replace("im_/", "id_/"),
    ] {
        assert!(!permits(original, &bad));
    }
}

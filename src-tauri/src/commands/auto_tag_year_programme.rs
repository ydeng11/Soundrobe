//! A narrow dated programme adapter. Current owner-controlled dates support an
//! estimate, never historical presence, recording identity or pressing proof.
use super::*;

pub(super) const KIND: &str = "public-dated-version-programme";
pub(super) const SOURCE: &str = "model:public-dated-version-programme";
const HOST: &str = "downloadsofthejulio.blogspot.com";

pub(super) fn allowed_url(input: &str) -> Option<reqwest::Url> {
    if input.len() > 400 || input.contains(['%', '\\']) || input.chars().any(char::is_whitespace) {
        return None;
    }
    let url = reqwest::Url::parse(input).ok()?;
    static PATH: OnceLock<Regex> = OnceLock::new();
    let path = PATH
        .get_or_init(|| Regex::new(r"^/[0-9]{4}/(?:0[1-9]|1[0-2])/[a-zA-Z0-9_-]+\.html$").unwrap());
    (url.scheme() == "https"
        && url.host_str() == Some(HOST)
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && path.is_match(url.path())
        && url.as_str() == input)
        .then_some(url)
}

fn attributes(tag: &str) -> BTreeMap<String, String> {
    static ATTR: OnceLock<Regex> = OnceLock::new();
    ATTR.get_or_init(|| Regex::new(r#"(?i)\b([a-z][a-z0-9-]*)\s*=\s*["']([^"']*)["']"#).unwrap())
        .captures_iter(tag)
        .map(|c| {
            (
                c[1].to_ascii_lowercase(),
                html_escape::decode_html_entities(&c[2]).into_owned(),
            )
        })
        .collect()
}

// Project text only; never inspect href/media attributes as evidence or follow
// them. Keep explicit line boundaries for programme and occurrence scoping.
fn projection(body: &str) -> (String, Vec<(usize, String)>) {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    let token = TOKEN.get_or_init(|| Regex::new(r"(?s)<!--.*?-->|<[^>]*>|[^<]+").unwrap());
    static HIDDEN: OnceLock<Regex> = OnceLock::new();
    let hidden_attr = HIDDEN.get_or_init(|| Regex::new(r"(?i)(?:\s)hidden(?:\s|=|/|>)").unwrap());
    let mut stack: Vec<(String, bool)> = Vec::new();
    let mut text = String::new();
    let mut nodes = Vec::new();
    for part in token.find_iter(body) {
        let value = part.as_str();
        if value.starts_with("<!--") {
            continue;
        }
        if !value.starts_with('<') {
            if !stack.last().is_some_and(|(_, hidden)| *hidden) {
                text.push_str(&html_escape::decode_html_entities(value));
            }
            continue;
        }
        let closing = value.starts_with("</");
        let name = value
            .trim_start_matches(['<', '/'])
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if closing {
            if let Some(at) = stack.iter().rposition(|(tag, _)| tag == &name) {
                stack.truncate(at);
            }
        }
        let inherited = stack.last().is_some_and(|(_, hidden)| *hidden);
        let attrs = attributes(value);
        let style = attrs
            .get("style")
            .map(|s| s.to_ascii_lowercase().replace(' ', ""))
            .unwrap_or_default();
        let hidden = inherited
            || matches!(name.as_str(), "script" | "style" | "template" | "noscript")
            || hidden_attr.is_match(value)
            || attrs.get("aria-hidden").is_some_and(|s| s == "true")
            || style.contains("display:none")
            || style.contains("visibility:hidden");
        if !hidden && !closing {
            nodes.push((part.start(), value.to_owned()));
        }
        if !hidden
            && matches!(
                name.as_str(),
                "br" | "p" | "div" | "h1" | "h2" | "li" | "tr"
            )
        {
            text.push('\n');
        }
        if !closing
            && !value.ends_with("/>")
            && !matches!(
                name.as_str(),
                "br" | "hr" | "img" | "meta" | "link" | "input"
            )
        {
            stack.push((name, hidden));
        }
    }
    (
        text.lines()
            .map(normal_space)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        nodes,
    )
}

struct Identity {
    id: String,
    published: OffsetDateTime,
    feed: reqwest::Url,
}

fn identity(url: &reqwest::Url, html: &str) -> Result<Identity, &'static str> {
    let (_, nodes) = projection(html);
    let mut ids = Vec::new();
    let mut canonicals = Vec::new();
    let mut bookmarks = Vec::new();
    let mut dates = Vec::new();
    for (_, tag) in nodes {
        let attrs = attributes(&tag);
        if attrs.get("itemprop").is_some_and(|s| s == "postId") {
            ids.push(
                attrs
                    .get("content")
                    .cloned()
                    .ok_or("missing_html_post_id")?,
            );
        }
        for (relation, values) in [("canonical", &mut canonicals), ("bookmark", &mut bookmarks)] {
            if attrs
                .get("rel")
                .is_some_and(|s| s.split_whitespace().any(|v| v == relation))
            {
                let raw = attrs.get("href").ok_or("missing_html_identity_url")?;
                // Only canonical may upgrade HTTP; identity never authorizes an HTTP fetch.
                let canonical = if relation == "canonical" {
                    raw.strip_prefix("http://").map(|s| format!("https://{s}"))
                } else {
                    None
                };
                values.push(
                    allowed_url(canonical.as_deref().unwrap_or(raw))
                        .ok_or("invalid_html_identity_url")?,
                );
            }
        }
        if attrs.get("itemprop").is_some_and(|s| s == "datePublished") {
            dates.push(
                OffsetDateTime::parse(
                    attrs.get("title").ok_or("missing_html_published")?,
                    &Rfc3339,
                )
                .map_err(|_| "invalid_html_published")?,
            );
        }
    }
    if ids.len() != 1
        || ids[0].is_empty()
        || ids[0].len() > 20
        || !ids[0].bytes().all(|b| b.is_ascii_digit())
        || canonicals.as_slice() != [url.clone()]
        || bookmarks.as_slice() != [url.clone()]
        || dates.len() != 1
    {
        return Err("ambiguous_or_mismatched_html_identity");
    }
    let feed = url
        .join(&format!("/feeds/posts/default/{}?alt=json", ids[0]))
        .map_err(|_| "invalid_feed_url")?;
    Ok(Identity {
        id: ids.remove(0),
        published: dates[0],
        feed,
    })
}

fn programme_header(line: &str) -> bool {
    !line.starts_with(|c: char| c.is_ascii_digit())
        && !line.to_ascii_lowercase().starts_with("cd")
        && line.split_once(" - ").is_some_and(|(artist, title)| {
            !artist.is_empty() && !title.is_empty() && !artist.contains(':')
        })
}

fn post_id(entry_id: &str) -> Option<&str> {
    static ID: OnceLock<Regex> = OnceLock::new();
    ID.get_or_init(|| {
        Regex::new(r"^tag:blogger\.com,1999:blog-[0-9]+\.post-([0-9]{1,20})$").unwrap()
    })
    .captures(entry_id)?
    .get(1)
    .map(|post| post.as_str())
}

fn entry_url(entry: &Value) -> Option<reqwest::Url> {
    let mut alternates = entry["link"]
        .as_array()?
        .iter()
        .filter(|link| link["rel"] == "alternate");
    let alternate = alternates.next()?;
    if alternates.next().is_some() || alternate["type"] != "text/html" {
        return None;
    }
    allowed_url(alternate["href"].as_str()?)
}

fn entry_date(entry: &Value, field: &str) -> Result<OffsetDateTime, &'static str> {
    entry[field]["$t"]
        .as_str()
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
        .ok_or("invalid_programme_date")
}

fn entry_evidence(
    target: &Target<'_>,
    lead: Option<&Lead>,
    url: &reqwest::Url,
    id: &Identity,
    entry: &Value,
) -> Result<Value, &'static str> {
    let entry_id = entry["id"]["$t"].as_str().ok_or("missing_feed_identity")?;
    if post_id(entry_id) != Some(id.id.as_str()) || entry_url(entry).as_ref() != Some(url) {
        return Err("mismatched_feed_identity");
    }
    let published = entry_date(entry, "published")?;
    let updated = entry_date(entry, "updated")?;
    if published.year() < 1900
        || published > OffsetDateTime::now_utc()
        || updated > OffsetDateTime::now_utc()
        || updated < published
        || updated.to_offset(published.offset()).date() != published.date()
        || published != id.published
        || published.date() != id.published.date()
        || lead.is_some_and(|lead| published_date(&lead.published) != Some(published.date()))
    {
        return Err("unbound_or_retrospective_programme_date");
    }
    if entry["content"]["type"] != "html" {
        return Err("invalid_programme_content_type");
    }
    let content = entry["content"]["$t"]
        .as_str()
        .ok_or("missing_programme_content")?;
    let (text, _) = projection(content);
    let (base, credit, role) =
        local_version(target.title, target.album).ok_or("missing_local_version_role")?;
    if role != "dub" || lead.is_some_and(|lead| article_key(&lead.version_credit) != credit) {
        return Err("incompatible_programme_version");
    }
    let base = article_key(base);
    let headers: Vec<_> = text
        .split_inclusive('\n')
        .scan(0, |offset, line| {
            let at = *offset;
            *offset += line.len();
            Some((at, line.trim_end_matches('\n')))
        })
        .filter(|(_, line)| programme_header(line))
        .collect();
    let expected = format!("{base} ");
    let mut programmes = headers.iter().enumerate().filter(|(_, (_, line))| {
        let Some((artist, title)) = line.split_once(" - ") else {
            return false;
        };
        target.credits.len() == 1
            && exact_artist_identity(&target.credits[0], artist)
            && (article_key(title) == base || article_key(title).starts_with(&expected))
    });
    let (at, &(start, heading)) = programmes.next().ok_or("missing_exact_programme")?;
    if programmes.next().is_some() {
        return Err("ambiguous_programme");
    }
    let end = headers
        .get(at + 1)
        .map_or(text.len(), |(offset, _)| *offset);
    let heading = safe_text(Some(heading)).ok_or("unsafe_programme_heading")?;
    let program = &text[start..end];
    if lead.is_some_and(|lead| {
        safe_text(Some(&lead.title_quote)).is_none_or(|quote| !heading.contains(quote))
    }) {
        return Err("unfetched_programme_excerpt");
    }
    static ROW: OnceLock<Regex> = OnceLock::new();
    let row = ROW.get_or_init(|| {
        Regex::new(r#"^\s*[0-9]+\)\.\s+(.+?)\s*-\s*([0-9]{1,2})[:"]([0-9]{2})\s*$"#).unwrap()
    });
    let expected_title = format!("{base} {credit} dub");
    let mut occurrences = Vec::new();
    let mut alternatives = Vec::new();
    let mut offset = start;
    let mut date_claim = None;
    let mut seen_row = false;
    for line in program.split_inclusive('\n') {
        let line_text = line.trim_end_matches('\n');
        if let Some(c) = row.captures(line_text) {
            seen_row = true;
            let seconds = c[3]
                .parse::<u32>()
                .ok()
                .filter(|n| *n < 60)
                .ok_or("invalid_row_duration")?;
            let seconds = c[2].parse::<u32>().unwrap() as f64 * 60.0 + seconds as f64;
            let key = article_key(&c[1]);
            if key == expected_title {
                safe_text(Some(line_text)).ok_or("unsafe_programme_row")?;
                occurrences.push((offset, line_text, seconds));
            } else if key.starts_with(&format!("{base} {credit} ")) && alternatives.len() < 4 {
                alternatives.push(safe_text(Some(line_text)).ok_or("unsafe_alternative_row")?);
            }
        } else if !seen_row && line_text.contains('[') && line_text.contains(']') {
            date_claim = Some(safe_text(Some(line_text)).ok_or("unsafe_programme_date_claim")?);
        }
        offset += line.len();
    }
    let [(row_start, matched, seconds)] = occurrences.as_slice() else {
        return Err(if occurrences.is_empty() {
            "missing_exact_programme_row"
        } else {
            "ambiguous_exact_programme_row"
        });
    };
    if (seconds - target.seconds).abs() > 1.0 {
        return Err("incompatible_programme_duration");
    }
    if lead.is_some_and(|lead| {
        safe_text(Some(&lead.circulation_quote)).is_none_or(|quote| !matched.contains(quote))
    }) {
        return Err("unfetched_programme_row_excerpt");
    }
    Ok(
        json!({"kind":KIND,"url":url.as_str(),"canonicalUrl":url.as_str(),"feedUrl":id.feed.as_str(),"postId":id.id,"entryId":entry_id,
        "published":entry["published"]["$t"],"updated":entry["updated"]["$t"],
        "programmeExcerpt":{"text":heading,"start":start,"end":start+heading.len()},
        "rowExcerpt":{"text":matched,"start":row_start,"end":row_start+matched.len()},
        "projection":"visible-html-lines-v1","programmeDateClaim":date_claim,"alternativeRows":alternatives,
        "versionCredit":lead.map_or(credit.as_str(), |lead| lead.version_credit.as_str()),"versionRole":role,"storedPerformer":target.performer,
        "reportedSeconds":seconds,"localSeconds":target.seconds,"durationToleranceSeconds":1.0,
        "contentSha256":format!("{:x}",Sha256::digest(content.as_bytes())),
        "contentProjectionSha256":format!("{:x}",Sha256::digest(text.as_bytes())),
        "mutableSource":true,"recordingOrOriginalPressingVerified":false,
        "dateScope":"current_mutable_programme_claimed_publication_era_only",
        "limitation":"Current self-published owner-controlled publication and update metadata are not historical proof of this row, first release, local audio identity or original pressing. Programme date ranges remain alternatives; this supports only a contextual model estimate."}),
    )
}

#[cfg(test)]
fn evidence(
    target: &Target<'_>,
    lead: &Lead,
    url: &reqwest::Url,
    id: &Identity,
    raw: &str,
) -> Result<Value, &'static str> {
    let feed: Value = serde_json::from_str(raw).map_err(|_| "invalid_programme_json")?;
    entry_evidence(target, Some(lead), url, id, &feed["entry"])
}

fn retain(
    cache: &CacheState,
    url: &reqwest::Url,
    status: u16,
    body: &str,
    field: &str,
    content_type: &str,
) -> Result<(String, String), &'static str> {
    let hash = format!("{:x}", Sha256::digest(body.as_bytes()));
    let key = format!("{:x}", Sha256::digest(format!("{url}\n{hash}")));
    let mut document = json!({"requestedUrl":url.as_str(),"finalUrl":url.as_str(),"httpStatus":status,
        "bodySha256":hash,"bodyBytes":body.len(),"contentType":content_type});
    document[field] = json!(body);
    cache
        .set_release_detail(DOCUMENT_CACHE, &key, &document)
        .map_err(|_| "document_retention_failed")?;
    Ok((key, hash))
}

pub(super) async fn acquire(
    target: &Target<'_>,
    lead: Option<&Lead>,
    url: &reqwest::Url,
    http: &reqwest::Client,
    cache: &CacheState,
    receipt: &mut Value,
) -> Result<Value, &'static str> {
    let (status, html, content_type) =
        fetch_document(http, url, "text/html")
            .await
            .map_err(|(reason, status)| {
                receipt["httpStatus"] = json!(status);
                reason
            })?;
    receipt["httpStatus"] = json!(status);
    receipt["postContentType"] = json!(content_type);
    let (post_key, post_hash) = retain(cache, url, status, &html, "html", &content_type)?;
    receipt["cacheKey"] = json!(post_key);
    receipt["bodySha256"] = json!(post_hash);
    let id = identity(url, &html)?;
    receipt["feedUrl"] = json!(id.feed.as_str());
    let (status, json, content_type) = fetch_document(http, &id.feed, "application/json")
        .await
        .map_err(|(reason, status)| {
            receipt["feedHttpStatus"] = json!(status);
            reason
        })?;
    receipt["feedHttpStatus"] = json!(status);
    receipt["feedContentType"] = json!(content_type);
    let (feed_key, feed_hash) = retain(cache, &id.feed, status, &json, "json", &content_type)?;
    receipt["feedCacheKey"] = json!(feed_key);
    receipt["feedBodySha256"] = json!(feed_hash);
    let feed: Value = serde_json::from_str(&json).map_err(|_| "invalid_programme_json")?;
    let mut source = entry_evidence(target, lead, url, &id, &feed["entry"])?;
    let (post_text, _) = projection(&html);
    if ["programmeExcerpt", "rowExcerpt"].iter().any(|field| {
        source[*field]["text"]
            .as_str()
            .is_none_or(|quote| !post_text.contains(quote))
    }) {
        return Err("post_feed_programme_disagreement");
    }
    source["documentCache"] = json!(DOCUMENT_CACHE);
    source["postCacheKey"] = json!(post_key);
    source["feedCacheKey"] = json!(feed_key);
    source["bodySha256"] = json!(post_hash);
    source["feedBodySha256"] = json!(feed_hash);
    Ok(source)
}

const NATIVE_ORIGIN: &str = "native-public-programme-search";

fn queried_artist(target: &Target<'_>) -> Option<String> {
    let [credit] = target.credits.as_slice() else {
        return None;
    };
    if !exact_artist_identity(credit, target.performer)
        || local_version(target.title, target.album)?.2 != "dub"
    {
        return None;
    }
    let ascii: String = credit
        .nfd()
        .filter(|c| !is_combining_mark(*c) && !matches!(c, '\'' | '’' | '‘'))
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let name = normal_space(&ascii);
    (name.len() <= 80 && name.is_ascii() && name.bytes().any(|b| b.is_ascii_alphabetic()))
        .then_some(name)
}

fn search_url(artist: &str) -> reqwest::Url {
    let mut url =
        reqwest::Url::parse("https://downloadsofthejulio.blogspot.com/feeds/posts/default")
            .unwrap();
    url.query_pairs_mut()
        .append_pair("alt", "json")
        .append_pair("max-results", "3")
        .append_pair("q", artist);
    url
}

fn search_entries<'a>(
    response: &'a Value,
    url: &reqwest::Url,
    proof: &mut Value,
) -> Result<&'a [Value], &'static str> {
    let feed = response.get("feed").ok_or("invalid_search_feed")?;
    let blog = feed["id"]["$t"].as_str().ok_or("invalid_search_blog")?;
    let blog_id = blog
        .strip_prefix("tag:blogger.com,1999:blog-")
        .filter(|id| !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()))
        .ok_or("invalid_search_blog")?;
    let query = url.query().ok_or("missing_search_query")?;
    let self_link = format!("https://www.blogger.com/feeds/{blog_id}/posts/default?{query}");
    let mut declared = feed["link"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|link| link["rel"] == "self");
    if !declared
        .next()
        .is_some_and(|link| link["type"] == "application/atom+xml" && link["href"] == self_link)
        || declared.next().is_some()
    {
        return Err("search_query_mismatch");
    }
    let entries = match feed.get("entry") {
        Some(entries) => entries
            .as_array()
            .ok_or("invalid_search_entries")?
            .as_slice(),
        None => &[],
    };
    let count = |key| {
        feed.get(key)
            .map(|value| {
                value["$t"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or("invalid_search_pagination")
            })
            .transpose()
    };
    let total = count("openSearch$totalResults")?;
    let start = count("openSearch$startIndex")?;
    let page = count("openSearch$itemsPerPage")?;
    let truncated = total.map(|total| total > entries.len());
    proof["returnedCount"] = json!(entries.len());
    proof["totalResults"] = json!(total);
    proof["truncated"] = json!(truncated);
    if entries.len() > LIMIT
        || page.is_some_and(|page| page > LIMIT || page < entries.len())
        || total.is_some_and(|total| total < entries.len())
        || start.is_some_and(|start| start != 1 && !(start == 0 && entries.is_empty()))
    {
        return Err("invalid_search_pagination");
    }
    match truncated {
        None => return Err("unknown_search_coverage"),
        Some(true) => return Err("truncated_search"),
        Some(false) => {}
    }
    let blog_prefix = format!("{blog}.post-");
    if entries.iter().any(|entry| {
        !entry["id"]["$t"]
            .as_str()
            .is_some_and(|id| id.starts_with(&blog_prefix) && post_id(id).is_some())
    }) {
        return Err("search_entry_blog_mismatch");
    }
    Ok(entries)
}

fn search_candidate(target: &Target<'_>, entry: &Value) -> Result<Value, &'static str> {
    let url = entry_url(entry).ok_or("invalid_search_entry_url")?;
    let id = entry["id"]["$t"]
        .as_str()
        .and_then(post_id)
        .ok_or("invalid_search_entry_id")?;
    let identity = Identity {
        id: id.into(),
        published: entry_date(entry, "published")?,
        feed: url
            .join(&format!("/feeds/posts/default/{id}?alt=json"))
            .map_err(|_| "invalid_feed_url")?,
    };
    entry_evidence(target, None, &url, &identity, entry)
}

fn bind_search_proof(
    mut proof: Value,
    candidate: &Value,
    source: &mut Value,
) -> Result<(), &'static str> {
    for (name, field) in [
        ("selectedEntryId", "entryId"),
        ("selectedPostId", "postId"),
        ("selectedPostUrl", "url"),
        ("selectedEntryPublished", "published"),
        ("selectedEntryUpdated", "updated"),
        ("selectedProjectionSha256", "contentProjectionSha256"),
    ] {
        if candidate[field] != source[field] {
            return Err("search_and_post_entry_disagreement");
        }
        proof[name] = candidate[field].clone();
    }
    for field in [
        "programmeExcerpt",
        "rowExcerpt",
        "programmeDateClaim",
        "alternativeRows",
    ] {
        if candidate[field] != source[field] {
            return Err("search_and_post_entry_disagreement");
        }
    }
    // The feed surfaces can rotate signed markup attributes. Retain both raw
    // hashes and require their normalized visible text to match exactly.
    proof["selectedContentSha256"] = candidate["contentSha256"].clone();
    proof.as_object_mut().unwrap().remove("status");
    source["searchProof"] = proof;
    source["leadOrigin"] = json!(NATIVE_ORIGIN);
    Ok(())
}

pub(super) async fn search<'a>(
    targets: &[Target<'a>],
    http: &reqwest::Client,
    cache: &CacheState,
    remaining_posts: &mut usize,
) -> (Vec<Context<'a>>, BTreeSet<usize>, Value) {
    let mut artists = BTreeMap::<_, Vec<_>>::new();
    for target in targets {
        if let Some(artist) = queried_artist(target) {
            artists.entry(artist).or_default().push(target);
        }
    }
    let mut searches = Vec::new();
    let mut attempts = Vec::new();
    let mut contexts = Vec::new();
    let mut conflicts = BTreeSet::new();
    for (artist, tracks) in artists.into_iter().take(LIMIT) {
        let url = search_url(&artist);
        let mut proof = json!({"queriedArtist":artist,"requestedUrl":url.as_str()});
        let reply = async {
            let (status, body, content_type) = fetch_document(http, &url, "application/json")
                .await
                .map_err(|(reason, status)| {
                    proof["httpStatus"] = json!(status);
                    reason
                })?;
            let (key, hash) = retain(cache, &url, status, &body, "json", &content_type)?;
            proof["finalUrl"] = json!(url.as_str());
            proof["contentType"] = json!(content_type);
            proof["httpStatus"] = json!(status);
            proof["cacheKey"] = json!(key);
            proof["bodySha256"] = json!(hash);
            proof["bodyBytes"] = json!(body.len());
            serde_json::from_str(&body).map_err(|_| "invalid_search_json")
        }
        .await;
        let entries = reply
            .as_ref()
            .map_err(|reason| *reason)
            .and_then(|response| search_entries(response, &url, &mut proof));
        let entries = match entries {
            Ok(entries) => entries,
            Err(reason) => {
                if matches!(reason, "truncated_search" | "unknown_search_coverage") {
                    conflicts.extend(tracks.iter().map(|target| target.track));
                }
                proof["status"] = json!(if proof.get("finalUrl").is_some() {
                    "held"
                } else {
                    "unavailable"
                });
                proof["reason"] = json!(reason);
                searches.push(proof);
                continue;
            }
        };
        proof["status"] = json!("validated");
        for target in tracks {
            let mut candidates = Vec::new();
            for entry in entries {
                match search_candidate(target, entry) {
                    Ok(candidate) => candidates.push(candidate),
                    Err("ambiguous_programme" | "ambiguous_exact_programme_row") => {
                        conflicts.insert(target.track);
                    }
                    Err(_) => {}
                }
            }
            let mut receipt = json!({"track":target.track,"kind":KIND,"leadOrigin":NATIVE_ORIGIN,
                "candidateCount":candidates.len(),"searchCacheKey":proof["cacheKey"]});
            if candidates.len() > 1 {
                conflicts.insert(target.track);
            }
            let mut attempted_post = false;
            let result = async {
                if conflicts.contains(&target.track) {
                    return Err("ambiguous_search_programme");
                }
                let [candidate] = candidates.as_slice() else {
                    return Err("no_compatible_search_programme");
                };
                if *remaining_posts == 0 {
                    return Err("programme_post_limit");
                }
                *remaining_posts -= 1;
                let url = candidate["url"]
                    .as_str()
                    .and_then(allowed_url)
                    .ok_or("invalid_search_entry_url")?;
                receipt["url"] = json!(url.as_str());
                attempted_post = true;
                let mut source = acquire(target, None, &url, http, cache, &mut receipt).await?;
                bind_search_proof(proof.clone(), candidate, &mut source)?;
                Ok(source)
            }
            .await;
            match result {
                Ok(source) => {
                    let year = source["published"].as_str().unwrap()[..4].into();
                    receipt["status"] = json!("validated");
                    receipt["inputSha256"] = json!(target.bound.content_sha256());
                    receipt["source"] = source.clone();
                    contexts.push(Context {
                        track: target.track,
                        bound: target.bound,
                        year,
                        source,
                    });
                }
                Err(reason) => {
                    // A hosted lead must not re-fetch a failed or contradictory
                    // native nomination and thereby bypass the search proof.
                    if attempted_post {
                        conflicts.insert(target.track);
                    }
                    receipt["status"] = json!("held");
                    receipt["reason"] = json!(reason);
                }
            }
            attempts.push(receipt);
        }
        searches.push(proof);
    }
    (
        contexts,
        conflicts,
        json!({"searches":searches,"attempts":attempts}),
    )
}

#[cfg(test)]
#[path = "auto_tag_year_programme_tests.rs"]
mod tests;

//! Read an explicitly connected, already-rendered Google Search result. This
//! adapter issues no navigation, page refresh, consent, or source-page request.
use super::LookupRequest;
use reqwest::{Client, Url};
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::sync::Mutex;

const SCRIPT: &str = include_str!("google_overview.js");
const SETTING: &str = "SOUNDROBE_GOOGLE_WEBDRIVER_SESSION";
const READ_INTERVAL: i64 = 15;
const CACHE_SECONDS: i64 = 300;

#[derive(Default)]
struct Recent {
    session: String,
    queries: Vec<String>,
    receipt: Value,
    expires: i64,
    next_read: i64,
}
static RECENT: Mutex<Option<Recent>> = Mutex::const_new(None);

fn unavailable(reason: &str) -> Value {
    json!({"status":"unavailable","reason":reason})
}

fn endpoint(session: &str) -> Option<Url> {
    let mut url = Url::parse(session).ok()?;
    let id = url.path().strip_prefix("/session/")?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    url.path_segments_mut().ok()?.extend(["execute", "sync"]);
    Some(url)
}

pub(super) async fn gather(request: &LookupRequest, cancelled: &AtomicBool) -> Value {
    let Ok(session) = std::env::var(SETTING) else {
        return unavailable("rendered_session_not_configured");
    };
    capture(&session, request, cancelled).await
}

async fn capture(session: &str, request: &LookupRequest, cancelled: &AtomicBool) -> Value {
    let Some(url) = endpoint(session) else {
        return unavailable("invalid_local_session");
    };
    let mut queries = Vec::new();
    for (artist, title) in std::iter::once((&request.folder_artist_hint, &request.album_hint))
        .chain(request.tracks.iter().map(|t| (&t.artist, &t.title)))
    {
        if let (Some(artist), Some(title)) = (artist, title) {
            let query = format!("{} {}", artist.trim(), title.trim());
            if !artist.trim().is_empty()
                && !title.trim().is_empty()
                && query.len() <= 240
                && !query.chars().any(char::is_control)
                && !queries.contains(&query)
            {
                queries.push(query);
            }
        }
        if queries.len() == 32 {
            break;
        }
    }
    if queries.is_empty() || cancelled.load(Ordering::Acquire) {
        return unavailable("no_active_query");
    }
    let Ok(mut slot) = RECENT.try_lock() else {
        return unavailable("capture_in_progress");
    };
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    if let Some(previous) = slot.as_ref().filter(|r| r.session == session) {
        if previous.queries == queries && previous.expires > now {
            return previous.receipt.clone();
        }
        if previous.next_read > now {
            return unavailable("capture_cooldown");
        }
    }
    let Ok(client) = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
    else {
        return unavailable("client_unavailable");
    };
    let mut next_read = now + READ_INTERVAL;
    let mut receipt = match client
        .post(url)
        .json(&json!({"script":SCRIPT,"args":[queries]}))
        .send()
        .await
    {
        Ok(response) if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => {
            let seconds = crate::infra::http::retry_after_seconds(&response).unwrap_or(60);
            next_read = now
                .saturating_add(i64::try_from(seconds).unwrap_or(i64::MAX))
                .max(next_read);
            json!({"status":"unavailable","reason":"rate_limited","retryAfterSeconds":seconds})
        }
        Ok(mut response) if response.status().is_success() => {
            let mut bytes = Vec::new();
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) if bytes.len() + chunk.len() <= 16384 => {
                        bytes.extend_from_slice(&chunk)
                    }
                    Ok(None) => break project(&bytes, &queries),
                    _ => break unavailable("invalid_capture"),
                }
            }
        }
        Ok(r) if matches!(r.status().as_u16(), 401 | 403) => unavailable("access_block"),
        _ => unavailable("session_unavailable"),
    };
    receipt["observedAtUnix"] = json!(now);
    *slot = Some(Recent {
        session: session.to_owned(),
        queries,
        expires: now
            + if receipt["status"] == "available" {
                CACHE_SECONDS
            } else {
                READ_INTERVAL
            },
        receipt: receipt.clone(),
        next_read,
    });
    receipt
}

fn project(bytes: &[u8], queries: &[String]) -> Value {
    let Ok(body) = serde_json::from_slice::<Value>(bytes) else {
        return unavailable("invalid_capture");
    };
    let row = &body["value"];
    if row["status"] == "unavailable" {
        return unavailable(match row["reason"].as_str() {
            Some(
                s @ ("access_block"
                | "no_matching_search"
                | "no_unique_overview"
                | "overview_without_attribution"),
            ) => s,
            _ => "invalid_capture",
        });
    }
    let Some(query) = row["query"]
        .as_str()
        .filter(|q| queries.iter().any(|x| x == q))
    else {
        return unavailable("query_mismatch");
    };
    let Some(text) = row["text"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.chars().count() <= 900)
    else {
        return unavailable("invalid_capture");
    };
    let Some(links) = row["citations"]
        .as_array()
        .filter(|l| !l.is_empty() && l.len() <= 4)
    else {
        return unavailable("missing_citations");
    };
    if row["status"] != "available"
        || !links.iter().all(|link| {
            link.as_str()
                .filter(|s| s.len() <= 2048)
                .and_then(|s| Url::parse(s).ok())
                .is_some_and(|u| {
                    u.scheme() == "https"
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.host_str()
                            .is_some_and(|h| h != "google.com" && !h.ends_with(".google.com"))
                })
        })
    {
        return unavailable("invalid_capture");
    }
    let mut source = Url::parse("https://www.google.com/search").unwrap();
    source.query_pairs_mut().append_pair("q", query);
    json!({"status":"available","kind":"google_ai_overview","sourceUrl":source.as_str(),"query":query,
        "text":text,"citedLinks":links,"scope":"unverified rendered overview; cited pages have not been fetched"})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postverify_overview_projects_only_cited_query_bound_text() {
        let queries = vec!["Lead Sessions".into()];
        let mut row = json!({"status":"available","query":"Lead Sessions","text":"Dated performance",
            "citations":["https://label.example/editions/2"],"unrelated":"private browser data"});
        let project_row = |row: &Value| {
            project(
                &serde_json::to_vec(&json!({"value":row})).unwrap(),
                &queries,
            )
        };
        let receipt = project_row(&row);
        assert_eq!(receipt["kind"], "google_ai_overview");
        assert_eq!(
            receipt["sourceUrl"],
            "https://www.google.com/search?q=Lead+Sessions"
        );
        assert!(!receipt.to_string().contains("private browser data"));
        row["query"] = json!("Different");
        assert_eq!(project_row(&row)["reason"], "query_mismatch");
        row["query"] = json!("Lead Sessions");
        row["citations"] = json!([]);
        assert_eq!(project_row(&row)["reason"], "missing_citations");
    }

    #[tokio::test]
    async fn postverify_capture_respects_retry_after_across_queries() {
        use std::io::{Read, Write};
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let session = format!("http://{}/session/testing", socket.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = socket.accept().unwrap();
            let mut bytes = [0; 8192];
            let n = stream.read(&mut bytes).unwrap();
            assert!(String::from_utf8_lossy(&bytes[..n])
                .starts_with("POST /session/testing/execute/sync "));
            stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 90\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let mut request = LookupRequest {
            folder_artist_hint: Some("Lead".into()),
            album_hint: Some("Sessions".into()),
            ..Default::default()
        };
        let cancelled = AtomicBool::new(false);
        let first = capture(&session, &request, &cancelled).await;
        handle.join().unwrap();
        assert_eq!(first["retryAfterSeconds"], 90);
        assert_eq!(capture(&session, &request, &cancelled).await, first);
        request.album_hint = Some("Other".into());
        assert_eq!(
            capture(&session, &request, &cancelled).await["reason"],
            "capture_cooldown"
        );
        for url in [
            "https://example.com/session/x",
            "http://127.0.0.1:3/session/x?token=a",
            "http://127.0.0.1:3/session/x/other",
        ] {
            assert!(endpoint(url).is_none());
        }
    }
}

//! Client of the web cabinet (contract 2 of docs/plans/meeting-recording.md).

use super::categories::{Category, Received};
use super::files::SummaryState;
use super::labels::Names;
use super::strings::Lang;
use super::transcript::default_name;
use super::types::ME;
use crate::settings::{AppSettings, SecretString};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Body of `POST /api/meetings`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payload {
    pub id: String,
    pub title: String,
    pub author: String,
    /// RFC 3339 with the local offset.
    pub started_at: String,
    pub duration_secs: u32,
    pub summary: Option<String>,
    pub summary_state: SummaryState,
    pub transcript: String,
    /// `null` takes the category away.
    pub category_id: Option<String>,
    /// Missing in what earlier versions left to upload: the cabinet decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<bool>,
    /// All names given to speakers, by their label in the transcript.
    #[serde(default)]
    pub speakers: Names,
}

/// Longest name of a speaker the cabinet takes, in UTF-16 units.
pub const MAX_SPEAKER_NAME: usize = 100;

/// Names by the labels the cabinet knows: "Я" and "Спикер 2", in Russian
/// whatever the language of the app. It refuses any other label.
pub fn speaker_names(names: &Names) -> Names {
    names
        .iter()
        .filter(|(label, _)| {
            *label == ME || label.parse::<u32>().is_ok_and(|n| (1..=999).contains(&n))
        })
        .map(|(label, name)| (default_name(label, Lang::Ru), name.clone()))
        .collect()
}

/// Why something did not reach a cloud.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadError {
    /// For the user, in the interface language.
    pub message: String,
    /// Trying again later can help without the user changing anything.
    pub retry: bool,
}

impl std::fmt::Display for UploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl UploadError {
    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retry: false,
        }
    }

    pub fn temporary(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retry: true,
        }
    }
}

pub struct Cabinet {
    base: Url,
    key: SecretString,
    lang: Lang,
}

/// The address with a scheme that keeps the key secret on the way: https, or
/// plain http to this computer only.
fn parse_address(address: &str, lang: Lang) -> Result<Url, String> {
    let address = address.trim();
    if address.is_empty() {
        return Err(lang.cabinet_no_url().to_string());
    }
    let url = Url::parse(address)
        .or_else(|_| Url::parse(&format!("https://{address}")))
        .map_err(|_| lang.cabinet_bad_url().to_string())?;
    let host = url.host_str().unwrap_or_default();
    let is_local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    match url.scheme() {
        "https" => {}
        "http" if is_local => {}
        // "cabinet.example:8080" parses with the host as a scheme.
        "http" => return Err(lang.cabinet_needs_https().to_string()),
        _ => return Err(lang.cabinet_bad_url().to_string()),
    }
    if host.is_empty() || !url.username().is_empty() || url.password().is_some() {
        return Err(lang.cabinet_bad_url().to_string());
    }
    Ok(url)
}

/// Whether meetings can be sent to the cabinet with these settings.
pub fn is_connected(settings: &AppSettings) -> bool {
    settings.meeting_cabinet_enabled && Cabinet::from_settings(settings).is_ok()
}

impl Cabinet {
    pub fn from_settings(settings: &AppSettings) -> Result<Self, String> {
        let lang = Lang::of(&settings.app_language);
        let base = parse_address(&settings.meeting_cabinet_url, lang)?;
        if settings.meeting_cabinet_key.0.is_empty() {
            return Err(lang.cabinet_no_key().to_string());
        }
        Ok(Self {
            base,
            key: settings.meeting_cabinet_key.clone(),
            lang,
        })
    }

    fn endpoint(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        url.set_query(None);
        url.set_fragment(None);
        let base = url.path().trim_end_matches('/').to_string();
        url.set_path(&format!("{base}{path}"));
        url
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, UploadError> {
        let response = request.bearer_auth(&self.key.0).send().await.map_err(|e| {
            // Only the kind: the error's text repeats the address.
            log::warn!(
                "Cabinet not reached (connect: {}, timeout: {})",
                e.is_connect(),
                e.is_timeout()
            );
            UploadError::temporary(self.lang.offline())
        })?;
        let status = response.status();
        let permanent = |text: &str| Err(UploadError::permanent(text));
        match status {
            StatusCode::OK => Ok(response),
            StatusCode::UNAUTHORIZED => permanent(self.lang.cabinet_wrong_key()),
            StatusCode::PAYLOAD_TOO_LARGE => permanent(self.lang.cabinet_too_large()),
            StatusCode::UNPROCESSABLE_ENTITY => permanent(self.lang.cabinet_invalid()),
            _ => Err(UploadError {
                message: format!("{}: {}", self.lang.cabinet_error(), status.as_u16()),
                retry: status.is_server_error()
                    || matches!(
                        status,
                        StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT
                    ),
            }),
        }
    }

    fn client(&self) -> Result<reqwest::Client, UploadError> {
        reqwest::Client::builder()
            .user_agent(crate::cloud::APP_TITLE)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(60))
            // A redirect would turn the POST into a GET or lead elsewhere.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| UploadError::temporary(e.to_string()))
    }

    /// Checks the address and the key.
    pub async fn ping(&self) -> Result<(), UploadError> {
        let request = self.client()?.get(self.endpoint("/api/ping"));
        self.send(request).await.map(drop)
    }

    /// Sends the meeting and returns its page. Sending it again updates it.
    pub async fn upload(&self, meeting: &Payload) -> Result<String, UploadError> {
        #[derive(Deserialize)]
        struct Answer {
            url: String,
        }
        let request = self
            .client()?
            .post(self.endpoint("/api/meetings"))
            .json(meeting);
        self.send(request)
            .await?
            .json::<Answer>()
            .await
            .map(|answer| answer.url)
            .map_err(|_| UploadError::permanent(self.lang.cabinet_error()))
    }

    /// Exchanges categories and returns the merged list. Has to be done before
    /// an upload: a category the cabinet does not know is lost.
    pub async fn sync_categories(
        &self,
        categories: &[Category],
    ) -> Result<Vec<Received>, UploadError> {
        #[derive(Serialize)]
        struct Request<'a> {
            categories: &'a [Category],
        }
        #[derive(Deserialize)]
        struct Answer {
            categories: Vec<Received>,
        }
        let request = self
            .client()?
            .post(self.endpoint("/api/categories/sync"))
            .json(&Request { categories });
        self.send(request)
            .await?
            .json::<Answer>()
            .await
            .map(|answer| answer.categories)
            .map_err(|_| UploadError::permanent(self.lang.cabinet_error()))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::meeting::mock_http::{Reply, Server};

    pub fn payload() -> Payload {
        Payload {
            id: "0b5f7c1e-0000-4000-8000-000000000001".into(),
            title: "Запуск".into(),
            author: "Анна".into(),
            started_at: "2026-12-29T14:30:00+03:00".into(),
            duration_secs: 2520,
            summary: None,
            summary_state: SummaryState::Off,
            transcript: "[00:00:04] Я: Привет.".into(),
            category_id: None,
            team: Some(false),
            speakers: Names::from([("Спикер 1".into(), "Олег".into())]),
        }
    }

    fn cabinet(address: &str) -> Cabinet {
        let mut settings = crate::settings::get_default_settings();
        settings.app_language = "ru".into();
        settings.meeting_cabinet_url = address.into();
        settings.meeting_cabinet_key = SecretString("ingest".into());
        Cabinet::from_settings(&settings).unwrap()
    }

    #[test]
    fn only_https_or_this_computer() {
        let ok = |a: &str| parse_address(a, Lang::Ru).map(|u| u.to_string());
        assert_eq!(ok("https://a.vercel.app").unwrap(), "https://a.vercel.app/");
        assert_eq!(ok("a.vercel.app/ ").unwrap(), "https://a.vercel.app/");
        assert!(ok("http://localhost:3000").is_ok());
        assert!(ok("http://127.0.0.1:3000").is_ok());
        assert!(ok("http://[::1]:3000").is_ok());
        for bad in [
            "",
            "http://a.vercel.app",
            "http://localhost.evil.com",
            "http://127.0.0.1@evil.com",
            "https://user:pw@a.com",
            "ftp://a.com",
            "file:///etc",
        ] {
            assert!(ok(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn the_contract_is_followed() {
        let server = Server::start(vec![
            Reply::json(200, r#"{"url":"https://c/m/1"}"#),
            Reply::json(200, "{}"),
        ])
        .await;
        let cabinet = cabinet(&format!("{}/", server.url));
        assert_eq!(cabinet.upload(&payload()).await.unwrap(), "https://c/m/1");
        cabinet.ping().await.unwrap();
        let requests = server.requests();
        assert_eq!(requests[0].line, "POST /api/meetings HTTP/1.1");
        assert_eq!(requests[0].header("authorization"), "Bearer ingest");
        let body: serde_json::Value = serde_json::from_str(&requests[0].body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "id": "0b5f7c1e-0000-4000-8000-000000000001",
                "title": "Запуск",
                "author": "Анна",
                "started_at": "2026-12-29T14:30:00+03:00",
                "duration_secs": 2520,
                "summary": null,
                "summary_state": "off",
                "transcript": "[00:00:04] Я: Привет.",
                "category_id": null,
                "team": false,
                "speakers": { "Спикер 1": "Олег" },
            })
        );
        assert_eq!(requests[1].line, "GET /api/ping HTTP/1.1");
        assert_eq!(requests[1].header("authorization"), "Bearer ingest");
    }

    #[tokio::test]
    async fn categories_are_exchanged() {
        let theirs = r#"{"categories":[{"id":"b","name":"Сайт","changed_at":"2026-12-30T10:00:00.120Z","deleted":true}]}"#;
        let server = Server::start(vec![Reply::json(200, theirs)]).await;
        let mine = Category {
            id: "a".into(),
            name: "Найм".into(),
            changed_at: "2026-12-30T10:00:00.120Z".into(),
            deleted: false,
            team: false,
        };
        let answer = cabinet(&server.url)
            .sync_categories(std::slice::from_ref(&mine))
            .await
            .unwrap();
        assert!(answer[0].deleted && answer[0].name == "Сайт");
        assert_eq!(answer[0].team, None, "an older cabinet does not say");
        let requests = server.requests();
        assert_eq!(requests[0].line, "POST /api/categories/sync HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&requests[0].body).unwrap(),
            serde_json::json!({ "categories": [{
                "id": "a", "name": "Найм", "team": false, "deleted": false,
                "changed_at": "2026-12-30T10:00:00.120Z",
            }] })
        );
    }

    #[tokio::test]
    async fn answers_decide_whether_to_retry() {
        for (status, retry) in [
            (401, false),
            (413, false),
            (422, false),
            (302, false),
            (429, true),
            (503, true),
        ] {
            let server = Server::start(vec![Reply::json(status, "{}")]).await;
            let error = cabinet(&server.url).upload(&payload()).await.unwrap_err();
            assert_eq!(error.retry, retry, "{status}: {error}");
            assert_eq!(server.requests().len(), 1, "a redirect is not followed");
        }
        let error = cabinet("http://127.0.0.1:9").ping().await.unwrap_err();
        assert!(error.retry);
        assert_eq!(error.message, "Нет связи");
    }
}

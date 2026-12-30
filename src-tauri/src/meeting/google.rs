//! Google sign-in (OAuth for installed apps: loopback redirect and PKCE) and
//! one Google Doc per meeting in the Drive folder "Popizdim".
//!
//! The scope `drive.file` only covers files Popizdim created. The refresh
//! token is kept in the macOS keychain; the e-mail address and the folder's id
//! are no secrets and live in a file, so asking for the status never touches
//! the keychain.

use super::cabinet::UploadError;
use super::files;
use super::ids::{base64_url, random_token};
use super::store::Copied;
use super::strings::Lang;
use super::types::GoogleStatus;
use super::uploads::Sent;
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

const SCOPES: &str = "openid email https://www.googleapis.com/auth/drive.file";
const FOLDER: &str = "Popizdim";
const DOC_TYPE: &str = "application/vnd.google-apps.document";
const FOLDER_TYPE: &str = "application/vnd.google-apps.folder";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
const KEYCHAIN_SERVICE: &str = "com.popizdim.desktop.google";
const KEYCHAIN_ACCOUNT: &str = "refresh-token";

/// Client id and secret of the installed app, set when Popizdim is built.
#[derive(Clone)]
struct Client {
    id: String,
    secret: String,
}

fn client() -> Option<Client> {
    let id = option_env!("POPIZDIM_GOOGLE_CLIENT_ID").unwrap_or("");
    let secret = option_env!("POPIZDIM_GOOGLE_CLIENT_SECRET").unwrap_or("");
    (!id.is_empty() && !secret.is_empty()).then(|| Client {
        id: id.to_string(),
        secret: secret.to_string(),
    })
}

/// Google's addresses; tests point them at a local server.
#[derive(Clone)]
struct Endpoints {
    auth: String,
    token: String,
    revoke: String,
    drive: String,
    upload: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
            drive: "https://www.googleapis.com/drive/v3".into(),
            upload: "https://www.googleapis.com/upload/drive/v3".into(),
        }
    }
}

/// What may be stored outside the keychain.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Account {
    email: String,
    folder_id: Option<String>,
}

fn account_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(super::root_dir(app)?.join("google.json"))
}

fn account(app: &AppHandle) -> Option<Account> {
    files::load_json(&account_path(app).ok()?)
}

pub fn status(app: &AppHandle) -> GoogleStatus {
    let available = client().is_some();
    GoogleStatus {
        available,
        email: account(app).filter(|_| available).map(|a| a.email),
    }
}

pub fn is_connected(app: &AppHandle) -> bool {
    status(app).email.is_some()
}

#[cfg(target_os = "macos")]
mod keychain {
    use super::{KEYCHAIN_ACCOUNT, KEYCHAIN_SERVICE};
    use security_framework::passwords;

    pub fn save(token: &str) -> Result<(), String> {
        passwords::set_generic_password(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, token.as_bytes())
            .map_err(|e| format!("keychain: {e}"))
    }

    pub fn load() -> Result<String, String> {
        passwords::get_generic_password(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
            .map_err(|e| format!("keychain: {e}"))
            .and_then(|bytes| String::from_utf8(bytes).map_err(|_| "keychain: not text".into()))
    }

    pub fn delete() {
        let _ = passwords::delete_generic_password(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT);
    }
}

#[cfg(not(target_os = "macos"))]
mod keychain {
    pub fn save(_token: &str) -> Result<(), String> {
        Err("only available on macOS".into())
    }
    pub fn load() -> Result<String, String> {
        Err("only available on macOS".into())
    }
    pub fn delete() {}
}

fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(crate::cloud::APP_TITLE)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())
}

/// One sign-in attempt.
struct SignIn {
    listener: TcpListener,
    redirect: String,
    state: String,
    verifier: String,
}

impl SignIn {
    async fn begin() -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        Ok(Self {
            listener,
            redirect: format!("http://127.0.0.1:{port}"),
            state: random_token()?,
            verifier: random_token()?,
        })
    }

    fn url(&self, endpoints: &Endpoints, client: &Client) -> Result<Url, String> {
        let challenge = base64_url(&Sha256::digest(self.verifier.as_bytes()));
        Url::parse_with_params(
            &endpoints.auth,
            [
                ("client_id", client.id.as_str()),
                ("redirect_uri", &self.redirect),
                ("response_type", "code"),
                ("scope", SCOPES),
                ("state", &self.state),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
                ("access_type", "offline"),
                // Google gives a refresh token only with a fresh consent.
                ("prompt", "consent"),
            ],
        )
        .map_err(|e| e.to_string())
    }

    /// Waits for the browser to come back with our `state`. Anything else
    /// that connects is turned away and does not end the attempt.
    async fn code(&self, page: &str) -> Result<String, String> {
        loop {
            let (socket, _) = self.listener.accept().await.map_err(|e| e.to_string())?;
            let answer = tokio::time::timeout(Duration::from_secs(5), self.answer(socket, page));
            match answer.await {
                Ok(Some(result)) => return result,
                Ok(None) | Err(_) => continue,
            }
        }
    }

    async fn answer(&self, mut socket: TcpStream, page: &str) -> Option<Result<String, String>> {
        let mut data = Vec::new();
        let mut buffer = [0u8; 2048];
        while !data.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = socket.read(&mut buffer).await.ok()?;
            if n == 0 || data.len() > 16_384 {
                return None;
            }
            data.extend_from_slice(&buffer[..n]);
        }
        let head = String::from_utf8_lossy(&data);
        let result = redirect_result(head.lines().next().unwrap_or_default(), &self.state);
        let (status, body) = match &result {
            Some(_) => ("200 OK", page),
            None => ("404 Not Found", ""),
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.shutdown().await;
        result
    }
}

/// The code (or the user's refusal) from the redirect's request line; `None`
/// unless it carries the right `state`.
fn redirect_result(request_line: &str, state: &str) -> Option<Result<String, String>> {
    let target = request_line.strip_prefix("GET ")?.split(' ').next()?;
    let url = Url::parse("http://127.0.0.1").ok()?.join(target).ok()?;
    if url.path() != "/" {
        return None;
    }
    let value = |name: &str| {
        url.query_pairs()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.to_string())
    };
    // Compared as digests, so timing tells nothing about the expected value.
    if Sha256::digest(value("state")?.as_bytes()) != Sha256::digest(state.as_bytes()) {
        log::warn!("Google sign-in: a request with a wrong state was ignored");
        return None;
    }
    match (value("code"), value("error")) {
        (Some(code), None) if !code.is_empty() => Some(Ok(code)),
        (_, error) => Some(Err(error.unwrap_or_else(|| "no code".to_string()))),
    }
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    scope: Option<String>,
}

/// Google's error code from a response, never its whole body.
async fn error_code(response: reqwest::Response) -> String {
    let status = response.status().as_u16();
    let code = response
        .json::<Value>()
        .await
        .ok()
        .and_then(|v| {
            let error = &v["error"];
            error
                .as_str()
                .or_else(|| error["status"].as_str())
                .map(str::to_string)
        })
        .filter(|code| {
            code.len() < 64 && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
    match code {
        Some(code) => format!("{status} {code}"),
        None => status.to_string(),
    }
}

async fn exchange_code(
    endpoints: &Endpoints,
    client: &Client,
    sign_in: &SignIn,
    code: &str,
) -> Result<Tokens, String> {
    let response = http()?
        .post(&endpoints.token)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", &client.id),
            ("client_secret", &client.secret),
            ("redirect_uri", &sign_in.redirect),
            ("code_verifier", &sign_in.verifier),
        ])
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    if !response.status().is_success() {
        return Err(format!("Google: {}", error_code(response).await));
    }
    response
        .json()
        .await
        .map_err(|_| "Google: unexpected answer".to_string())
}

/// The address in an ID token. Its signature is not checked: it came straight
/// from Google over TLS, and it is only shown to the user.
fn email_of(id_token: &str) -> Option<String> {
    use base64::Engine;
    let payload = id_token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims["email"].as_str().map(str::to_string)
}

/// Ends the previous attempt when the user starts a new one.
static ATTEMPT: Mutex<Option<oneshot::Sender<()>>> = Mutex::new(None);

pub async fn connect(app: &AppHandle) -> Result<(), String> {
    let client = client().ok_or("this build has no Google credentials")?;
    let endpoints = Endpoints::default();
    let lang = Lang::of(&crate::settings::get_settings(app).app_language);
    let (replaced_tx, replaced) = oneshot::channel();
    // Dropping the previous sender wakes the attempt before this one.
    *ATTEMPT.lock().unwrap_or_else(|e| e.into_inner()) = Some(replaced_tx);

    let sign_in = SignIn::begin().await?;
    app.opener()
        .open_url(sign_in.url(&endpoints, &client)?.as_str(), None::<&str>)
        .map_err(|e| e.to_string())?;
    let page = match lang {
        Lang::Ru => "<!doctype html><meta charset=utf-8><title>Popizdim</title><body style='font:16px system-ui;margin:15vh auto;max-width:24em;text-align:center'>Готово. Можно закрыть эту вкладку и вернуться в Popizdim.",
        Lang::En => "<!doctype html><meta charset=utf-8><title>Popizdim</title><body style='font:16px system-ui;margin:15vh auto;max-width:24em;text-align:center'>Done. You can close this tab and return to Popizdim.",
    };
    let code = tokio::select! {
        code = tokio::time::timeout(SIGN_IN_TIMEOUT, sign_in.code(page)) => {
            code.map_err(|_| "the sign-in took too long".to_string())??
        }
        _ = replaced => return Err("another sign-in was started".to_string()),
    };
    let tokens = exchange_code(&endpoints, &client, &sign_in, &code).await?;
    // The user can untick Drive on Google's page.
    if !tokens
        .scope
        .as_deref()
        .is_some_and(|s| s.contains("auth/drive.file"))
    {
        return Err("access to Google Drive was not granted".to_string());
    }
    let refresh = tokens
        .refresh_token
        .ok_or("Google gave no permanent access")?;
    keychain::save(&refresh)?;
    let account = Account {
        email: tokens
            .id_token
            .as_deref()
            .and_then(email_of)
            .unwrap_or_else(|| "Google".to_string()),
        folder_id: None,
    };
    files::save_json(&account_path(app)?, &account).map_err(|e| e.to_string())
}

/// Forgets the account here first, then tells Google (which may be offline).
pub async fn disconnect(app: &AppHandle) -> Result<(), String> {
    let token = keychain::load();
    keychain::delete();
    let _ = std::fs::remove_file(account_path(app)?);
    if let Ok(token) = token {
        let revoked = http()?
            .post(Endpoints::default().revoke)
            .form(&[("token", token.as_str())])
            .send()
            .await;
        if !revoked.is_ok_and(|r| r.status().is_success()) {
            log::warn!("Google did not confirm that access was revoked");
        }
    }
    Ok(())
}

/// Google Drive with a fresh access token.
struct Drive {
    endpoints: Endpoints,
    http: reqwest::Client,
    access_token: String,
    lang: Lang,
}

impl Drive {
    async fn sign_in(
        endpoints: Endpoints,
        client: &Client,
        refresh_token: &str,
        lang: Lang,
    ) -> Result<Self, UploadError> {
        let http = http().map_err(UploadError::temporary)?;
        let response = http
            .post(&endpoints.token)
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
                ("client_id", &client.id),
                ("client_secret", &client.secret),
            ])
            .send()
            .await
            .map_err(|_| UploadError::temporary(lang.offline()))?;
        if !response.status().is_success() {
            let temporary = response.status().is_server_error();
            let code = error_code(response).await;
            log::warn!("Google sign-in refresh failed: {code}");
            return Err(if temporary {
                UploadError::temporary(format!("{}: {code}", lang.google_error()))
            } else {
                UploadError::permanent(lang.google_reconnect())
            });
        }
        let tokens: Tokens = response
            .json()
            .await
            .map_err(|_| UploadError::temporary(lang.google_error()))?;
        Ok(Self {
            endpoints,
            http,
            access_token: tokens.access_token,
            lang,
        })
    }

    async fn ask(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, UploadError> {
        request
            .bearer_auth(&self.access_token)
            .send()
            .await
            .map_err(|_| UploadError::temporary(self.lang.offline()))
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Value, UploadError> {
        self.accept(self.ask(request).await?).await
    }

    async fn accept(&self, response: reqwest::Response) -> Result<Value, UploadError> {
        self.check(response)
            .await?
            .json()
            .await
            .map_err(|_| UploadError::temporary(self.lang.google_error()))
    }

    /// The answer itself, unless it is an error.
    async fn check(&self, response: reqwest::Response) -> Result<reqwest::Response, UploadError> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let code = error_code(response).await;
        log::warn!("Google Drive answered {code}");
        let message = format!("{}: {code}", self.lang.google_error());
        Err(match status {
            StatusCode::UNAUTHORIZED => UploadError::permanent(self.lang.google_reconnect()),
            s if s.is_server_error() || s == StatusCode::TOO_MANY_REQUESTS => {
                UploadError::temporary(message)
            }
            _ => UploadError::permanent(message),
        })
    }

    /// Id of the newest file with this private mark, if any.
    async fn find(&self, mark: &str) -> Result<Option<String>, UploadError> {
        let query =
            format!("appProperties has {{ key='popizdim' and value='{mark}' }} and trashed=false");
        let found = self
            .send(
                self.http
                    .get(format!("{}/files", self.endpoints.drive))
                    .query(&[
                        ("q", query.as_str()),
                        ("fields", "files(id)"),
                        ("pageSize", "1"),
                    ]),
            )
            .await?;
        Ok(found["files"][0]["id"].as_str().map(str::to_string))
    }

    fn created(&self, answer: Value) -> Result<String, UploadError> {
        answer["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| UploadError::temporary(self.lang.google_error()))
    }

    async fn folder(&self) -> Result<String, UploadError> {
        if let Some(id) = self.find("folder").await? {
            return Ok(id);
        }
        let request = self
            .http
            .post(format!("{}/files?fields=id", self.endpoints.drive))
            .json(&json!({
                "name": FOLDER,
                "mimeType": FOLDER_TYPE,
                "appProperties": { "popizdim": "folder" },
            }));
        self.created(self.send(request).await?)
    }

    /// Whether the document is still there. In the owner's trash it is not.
    async fn is_there(&self, id: &str) -> Result<bool, UploadError> {
        let request = self
            .http
            .get(format!("{}/files/{id}", self.endpoints.drive))
            .query(&[("fields", "trashed")])
            .bearer_auth(&self.access_token)
            .build()
            .map_err(|e| UploadError::temporary(e.without_url().to_string()))?;
        let response = self
            .http
            .execute(request)
            .await
            .map_err(|_| UploadError::temporary(self.lang.offline()))?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(false);
        }
        let file = self.accept(response).await?;
        Ok(file["trashed"].as_bool() != Some(true))
    }

    /// Writes the meeting's document: the one it has (`known`, or found when
    /// the answer to an earlier attempt was lost), or a new one. Google Docs
    /// converts the page both times; an update replaces the whole content.
    async fn put_doc(
        &self,
        known: Option<&str>,
        meeting_id: &str,
        title: &str,
        html: &str,
    ) -> Result<String, UploadError> {
        let existing = match known {
            Some(id) if self.is_there(id).await? => Some(id.to_string()),
            Some(_) => None,
            None => self.find(meeting_id).await?,
        };
        let (request, metadata) = match &existing {
            Some(id) => (
                self.http
                    .patch(format!("{}/files/{id}", self.endpoints.upload)),
                json!({ "name": title }),
            ),
            None => (
                self.http.post(format!("{}/files", self.endpoints.upload)),
                json!({
                    "name": title,
                    "mimeType": DOC_TYPE,
                    "parents": [self.folder().await?],
                    "appProperties": { "popizdim": meeting_id },
                }),
            ),
        };
        let boundary = random_token().map_err(UploadError::temporary)?;
        let body = format!(
            "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: text/html; charset=UTF-8\r\n\r\n{html}\r\n--{boundary}--\r\n"
        );
        let request = request
            .query(&[("uploadType", "multipart"), ("fields", "id")])
            .header(
                "Content-Type",
                format!("multipart/related; boundary={boundary}"),
            )
            .body(body);
        self.created(self.send(request).await?)
    }

    /// Lets anyone with the link read the document.
    async fn open(&self, id: &str) -> Result<(), UploadError> {
        let request = self
            .http
            .post(format!("{}/files/{id}/permissions", self.endpoints.drive))
            .query(&[("fields", "id")])
            .json(&json!({ "role": "reader", "type": "anyone" }));
        self.check(self.ask(request).await?).await.map(drop)
    }

    /// Takes back what [`Self::open`] gave.
    async fn close(&self, id: &str) -> Result<(), UploadError> {
        let request = self.http.delete(format!(
            "{}/files/{id}/permissions/anyoneWithLink",
            self.endpoints.drive
        ));
        let response = self.ask(request).await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        self.check(response).await.map(drop)
    }

    /// Writes the document, then opens or closes it as `by_link` says. A
    /// document Popizdim did not open is never closed: the owner may have
    /// shared it in Google. The document counts as uploaded even if its access
    /// could not be changed.
    async fn publish(
        &self,
        known: Option<&Copied>,
        by_link: bool,
        meeting_id: &str,
        title: &str,
        html: &str,
    ) -> Result<Sent, UploadError> {
        let place = self
            .put_doc(known.map(|c| c.place.as_str()), meeting_id, title, html)
            .await?;
        // A document made anew is closed, whatever the one before was.
        let was_open = known.is_some_and(|c| c.open && c.place == place);
        let (changed, text) = match (was_open, by_link) {
            (false, true) => (self.open(&place).await, self.lang.google_not_opened()),
            (true, false) => (self.close(&place).await, self.lang.google_not_closed()),
            _ => (Ok(()), ""),
        };
        let problem = changed.err().map(|e| UploadError {
            message: format!("{text}. {}", e.message),
            ..e
        });
        Ok(Sent {
            place,
            open: if problem.is_some() { was_open } else { by_link },
            problem,
        })
    }
}

/// Puts the meeting into Google Docs. `known` is the document of an earlier
/// upload; it is updated. `by_link`: anyone with the link may read it.
pub async fn upload(
    app: &AppHandle,
    known: Option<&Copied>,
    by_link: bool,
    meeting_id: &str,
    title: &str,
    html: &str,
) -> Result<Sent, UploadError> {
    let lang = Lang::of(&crate::settings::get_settings(app).app_language);
    let client = client().ok_or_else(|| UploadError::permanent(lang.google_reconnect()))?;
    let token = tauri::async_runtime::spawn_blocking(keychain::load)
        .await
        .map_err(|e| UploadError::temporary(e.to_string()))?
        .map_err(|e| {
            log::warn!("No Google sign-in: {e}");
            UploadError::permanent(lang.google_reconnect())
        })?;
    Drive::sign_in(Endpoints::default(), &client, &token, lang)
        .await?
        .publish(known, by_link, meeting_id, title, html)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meeting::mock_http::{Reply, Server};

    fn test_client() -> Client {
        Client {
            id: "id".into(),
            secret: "s3cret".into(),
        }
    }

    fn endpoints(url: &str) -> Endpoints {
        Endpoints {
            auth: format!("{url}/auth"),
            token: format!("{url}/token"),
            revoke: format!("{url}/revoke"),
            drive: format!("{url}/drive"),
            upload: format!("{url}/upload"),
        }
    }

    async fn visit(address: &str, target: &str) -> String {
        let mut socket = TcpStream::connect(address.trim_start_matches("http://"))
            .await
            .unwrap();
        socket
            .write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut answer = String::new();
        socket.read_to_string(&mut answer).await.unwrap();
        answer
    }

    #[tokio::test]
    async fn only_the_redirect_with_our_state_is_accepted() {
        let sign_in = SignIn::begin().await.unwrap();
        let url = sign_in
            .url(&endpoints("https://g"), &test_client())
            .unwrap();
        let param = |name: &str| {
            url.query_pairs()
                .find(|(n, _)| n == name)
                .unwrap()
                .1
                .to_string()
        };
        assert_eq!(param("code_challenge_method"), "S256");
        assert_eq!(
            param("code_challenge"),
            base64_url(&Sha256::digest(sign_in.verifier.as_bytes()))
        );
        assert_eq!(param("scope"), SCOPES);
        assert!(!url.as_str().contains(&sign_in.verifier));
        let (address, state) = (sign_in.redirect.clone(), param("state"));
        assert_eq!(param("redirect_uri"), address);

        let browser = tokio::spawn(async move {
            let stray = visit(&address, "/favicon.ico").await;
            let forged = visit(&address, "/?code=evil&state=guess").await;
            let real = visit(&address, &format!("/?state={state}&code=4%2Fgood")).await;
            // One use only: the listener is gone afterwards.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let again = TcpStream::connect(address.trim_start_matches("http://")).await;
            (stray, forged, real, again.is_err())
        });
        let code = sign_in.code("ready").await.unwrap();
        drop(sign_in);
        assert_eq!(code, "4/good");
        let (stray, forged, real, closed) = browser.await.unwrap();
        assert!(stray.starts_with("HTTP/1.1 404") && forged.starts_with("HTTP/1.1 404"));
        assert!(real.starts_with("HTTP/1.1 200") && real.ends_with("ready"));
        assert!(closed);
    }

    #[test]
    fn a_refusal_ends_the_attempt() {
        assert_eq!(
            redirect_result("GET /?error=access_denied&state=s HTTP/1.1", "s"),
            Some(Err("access_denied".into()))
        );
        assert_eq!(redirect_result("POST /?code=a&state=s HTTP/1.1", "s"), None);
        assert_eq!(redirect_result("GET /?code=a HTTP/1.1", "s"), None);
    }

    #[tokio::test]
    async fn a_code_becomes_tokens() {
        let id_token = format!("h.{}.s", base64_url(br#"{"email":"a@b.c"}"#));
        let server = Server::start(vec![
            Reply::json(
                200,
                &json!({ "access_token": "a", "refresh_token": "r", "id_token": id_token, "scope": SCOPES })
                    .to_string(),
            ),
            Reply::json(400, r#"{"error":"invalid_grant","error_description":"code 4/good"}"#),
        ])
        .await;
        let sign_in = SignIn::begin().await.unwrap();
        let endpoints = endpoints(&server.url);
        let tokens = exchange_code(&endpoints, &test_client(), &sign_in, "4/good")
            .await
            .unwrap();
        assert_eq!(tokens.refresh_token.as_deref(), Some("r"));
        assert_eq!(
            tokens.id_token.as_deref().and_then(email_of).as_deref(),
            Some("a@b.c")
        );
        let body = &server.requests()[0].body;
        assert!(body.contains(&format!("code_verifier={}", sign_in.verifier)));
        assert!(body.contains("code=4%2Fgood"));
        let error = exchange_code(&endpoints, &test_client(), &sign_in, "4/good").await;
        assert_eq!(error.err().unwrap(), "Google: 400 invalid_grant");
    }

    async fn drive(server: &Server) -> Result<Drive, UploadError> {
        Drive::sign_in(endpoints(&server.url), &test_client(), "refresh", Lang::Ru).await
    }

    #[tokio::test]
    async fn a_document_is_created_in_the_folder() {
        let server = Server::start(vec![
            Reply::json(200, r#"{"access_token":"at"}"#),
            Reply::json(200, r#"{"files":[]}"#),
            Reply::json(200, r#"{"files":[]}"#),
            Reply::json(200, r#"{"id":"folder1"}"#),
            Reply::json(200, r#"{"id":"doc1"}"#),
        ])
        .await;
        let drive = drive(&server).await.unwrap();
        let id = drive
            .put_doc(None, "m-1", "Запуск", "<h1>Запуск</h1>")
            .await
            .unwrap();
        assert_eq!(id, "doc1");
        let requests = server.requests();
        assert_eq!(requests[1].header("authorization"), "Bearer at");
        assert!(requests[3].body.contains(FOLDER_TYPE));
        let upload = &requests[4];
        assert!(upload.line.contains("uploadType=multipart"));
        assert!(upload.body.contains(DOC_TYPE) && upload.body.contains("Content-Type: text/html"));
        assert!(upload.body.contains(r#""parents":["folder1"]"#));
        assert!(upload.body.contains(r#""popizdim":"m-1""#));
        assert!(upload.body.contains("<h1>Запуск</h1>"));
    }

    #[tokio::test]
    async fn a_document_that_exists_is_updated() {
        let token = || Reply::json(200, r#"{"access_token":"at"}"#);
        let doc = || Reply::json(200, r#"{"id":"doc1"}"#);
        let found = Reply::json(200, r#"{"files":[{"id":"doc1"}]}"#);
        let server = Server::start(vec![token(), found, doc()]).await;
        let lost = drive(&server).await.unwrap();
        let id = lost.put_doc(None, "m-1", "t", "x").await.unwrap();
        assert_eq!(id, "doc1");
        assert!(server.requests()[2]
            .line
            .starts_with("PATCH /upload/files/doc1?uploadType=multipart"));

        let there = Reply::json(200, r#"{"trashed":false}"#);
        let server = Server::start(vec![token(), there, doc()]).await;
        let known = drive(&server).await.unwrap();
        known
            .put_doc(Some("doc1"), "m-1", "Новое", "<h1>Новое</h1>")
            .await
            .unwrap();
        let requests = server.requests();
        assert!(requests[1].line.starts_with("GET /drive/files/doc1?"));
        assert!(requests[2].line.starts_with("PATCH "));
        assert!(requests[2].body.contains(r#"{"name":"Новое"}"#));
        assert!(!requests[2].body.contains("parents"));
        assert!(requests[2].body.contains("Content-Type: text/html"));
        assert!(requests[2].body.contains("<h1>Новое</h1>"));
    }

    #[tokio::test]
    async fn a_document_the_owner_deleted_is_made_anew() {
        for gone in [
            Reply::json(404, "{}"),
            Reply::json(200, r#"{"trashed":true}"#),
        ] {
            let server = Server::start(vec![
                Reply::json(200, r#"{"access_token":"at"}"#),
                gone,
                Reply::json(200, r#"{"files":[{"id":"folder1"}]}"#),
                Reply::json(200, r#"{"id":"doc2"}"#),
            ])
            .await;
            let drive = drive(&server).await.unwrap();
            let id = drive.put_doc(Some("doc1"), "m", "t", "x").await.unwrap();
            assert_eq!(id, "doc2");
            assert!(server.requests()[3].line.starts_with("POST /upload/files"));
        }
    }

    /// Uploads over `known` (id and whether we opened it); the document gets the
    /// id "doc1". Returns the result and the requests after the upload.
    async fn published(
        known: Option<(&str, bool)>,
        by_link: bool,
        answer: Option<Reply>,
    ) -> (Sent, Vec<String>) {
        let doc = || Reply::json(200, r#"{"id":"doc1"}"#);
        let mut replies = vec![Reply::json(200, r#"{"access_token":"at"}"#)];
        match known {
            Some(("doc1", _)) => replies.push(Reply::json(200, r#"{"trashed":false}"#)),
            Some(_) => replies.extend([
                Reply::json(404, "{}"),
                Reply::json(200, r#"{"files":[{"id":"folder1"}]}"#),
            ]),
            None => replies.push(Reply::json(200, r#"{"files":[{"id":"doc1"}]}"#)),
        }
        replies.push(doc());
        let before = replies.len();
        // An unexpected request finds no server and shows up as a problem.
        replies.extend(answer);
        let server = Server::start(replies).await;
        let known = known.map(|(place, open)| Copied {
            revision: 1,
            place: place.into(),
            open,
        });
        let sent = drive(&server)
            .await
            .unwrap()
            .publish(known.as_ref(), by_link, "m", "t", "x")
            .await
            .unwrap();
        assert_eq!(sent.place, "doc1");
        let after = server.requests().split_off(before);
        let lines = after.into_iter().map(|r| {
            let line = r.line.trim_end_matches(" HTTP/1.1").to_string();
            format!("{line} {}", r.body).trim_end().to_string()
        });
        (sent, lines.collect())
    }

    const OPENED: &str =
        r#"POST /drive/files/doc1/permissions?fields=id {"role":"reader","type":"anyone"}"#;
    const CLOSED: &str = "DELETE /drive/files/doc1/permissions/anyoneWithLink";

    #[tokio::test]
    async fn a_document_is_opened_once_when_the_owner_wants_it() {
        // New, uploaded before without the switch, and made anew.
        for known in [None, Some(("doc1", false)), Some(("gone", true))] {
            let ok = Reply::json(200, r#"{"id":"anyoneWithLink"}"#);
            let (sent, requests) = published(known, true, Some(ok)).await;
            assert_eq!((sent.open, sent.problem), (true, None));
            assert_eq!(requests, [OPENED]);
        }
        let (sent, requests) = published(Some(("doc1", true)), true, None).await;
        assert_eq!((sent.open, sent.problem), (true, None));
        assert!(requests.is_empty());
    }

    #[tokio::test]
    async fn access_we_did_not_give_is_left_alone() {
        for known in [None, Some(("doc1", false)), Some(("gone", true))] {
            let (sent, requests) = published(known, false, None).await;
            assert_eq!((sent.open, sent.problem), (false, None));
            assert!(requests.is_empty());
        }
    }

    #[tokio::test]
    async fn a_document_we_opened_is_closed_with_the_switch_off() {
        for answer in [Reply::json(204, ""), Reply::json(404, "{}")] {
            let (sent, requests) = published(Some(("doc1", true)), false, Some(answer)).await;
            assert_eq!((sent.open, sent.problem), (false, None));
            assert_eq!(requests, [CLOSED]);
        }
    }

    #[tokio::test]
    async fn a_refused_change_of_access_keeps_the_document_and_the_truth() {
        let refused = || Some(Reply::json(403, "{}"));
        let (sent, _) = published(None, true, refused()).await;
        assert!(!sent.open);
        let problem = sent.problem.unwrap();
        assert!(!problem.retry && problem.message.contains("не открыт по ссылке"));

        let (sent, _) = published(Some(("doc1", true)), false, refused()).await;
        assert!(sent.open, "it is still open");
        assert!(sent.problem.unwrap().message.contains("всё ещё открыт"));
        let busy = Some(Reply::json(503, "{}"));
        let (sent, _) = published(Some(("doc1", true)), false, busy).await;
        assert!(sent.open && sent.problem.unwrap().retry);
    }

    #[tokio::test]
    async fn a_revoked_sign_in_asks_to_connect_again() {
        let server = Server::start(vec![Reply::json(400, r#"{"error":"invalid_grant"}"#)]).await;
        let error = drive(&server).await.err().unwrap();
        assert!(!error.retry);
        assert!(error.message.contains("подключите аккаунт"));
        let server = Server::start(vec![
            Reply::json(200, r#"{"access_token":"at"}"#),
            Reply::json(503, "{}"),
        ])
        .await;
        let error = drive(&server)
            .await
            .unwrap()
            .put_doc(None, "m", "t", "x")
            .await
            .unwrap_err();
        assert!(error.retry);
    }
}

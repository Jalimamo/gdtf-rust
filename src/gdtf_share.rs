//! Access to the public API of [GDTF-Share](https://gdtf-share.com). All requests are blocking.

use std::collections::HashMap;
use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use bytes::Bytes;
use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use serde::Deserialize;

const API_URL: &str = "https://gdtf-share.com/apis/public";
const TIMEOUT: Duration = Duration::from_secs(60);
/// A shared account, which is meant to be used by everyone
const PUBLIC_USER: &str = "Bugmenot";
const PUBLIC_PASSWORD: &str = "1234567";

/// A session at GDTF-Share. It can be used by multiple threads at the same time.
pub struct GdtfShare {
    client: Client,
    user: String,
    password: String,
    last_login: Mutex<Instant>,
}

impl GdtfShare {
    /// Uses a public account, so no own account is needed. It is shared with all other users of this crate,
    /// so `login` with an own account is more reliable.
    pub fn login_public() -> Result<Self, ShareError> {
        Self::login(PUBLIC_USER, PUBLIC_PASSWORD)
    }

    pub fn login(user: &str, password: &str) -> Result<Self, ShareError> {
        let client = Client::builder().cookie_store(true).timeout(TIMEOUT).build()?;
        let share = Self {
            client, user: user.into(), password: password.into(), last_login: Mutex::new(Instant::now())
        };
        share.request_login()?;

        Ok(share)
    }

    /// All revisions of all fixtures
    pub fn list(&self) -> Result<Vec<ShareFixture>, ShareError> {
        let no_parameters: HashMap<&str, &str> = HashMap::new();
        let response = self.with_login(|| self.client.post(format!("{API_URL}/getList.php")).json(&no_parameters).send())?;

        Ok(response.json::<ListResponse>()?.list)
    }

    /// Downloads the .gdtf file with the revision ID. The result can be used for `GdtfFile::from_bytes`.
    pub fn download(&self, rid: u64) -> Result<Bytes, ShareError> {
        let response = self.with_login(||
            self.client.get(format!("{API_URL}/downloadFile.php")).query(&[("rid", rid)]).send()
        )?;

        Ok(response.bytes()?)
    }

    /// Logs in again and repeats the request, if the session has expired
    fn with_login(&self, request: impl Fn() -> reqwest::Result<Response>) -> Result<Response, ShareError> {
        let start = Instant::now();
        let mut response = request()?;

        if response.status() == StatusCode::UNAUTHORIZED {
            self.renew_login(start)?;
            response = request()?;
        }

        if response.status().is_success() {
            Ok(response)
        } else {
            Err(ShareError::Rejected { status: response.status().as_u16(), answer: response.text()? })
        }
    }

    /// Does nothing, if another thread has already logged in again since the failed request was started
    fn renew_login(&self, request_start: Instant) -> Result<(), ShareError> {
        let mut last_login = self.last_login.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        if *last_login <= request_start {
            self.request_login()?;
            *last_login = Instant::now();
        }

        Ok(())
    }

    fn request_login(&self) -> Result<(), ShareError> {
        let credentials = HashMap::from([("user", &self.user), ("password", &self.password)]);
        let response: LoginResponse = self.client.post(format!("{API_URL}/login.php")).json(&credentials).send()?.json()?;

        if response.result {
            Ok(())
        } else {
            Err(ShareError::LoginFailed(response.error.unwrap_or_default()))
        }
    }
}

#[derive(Deserialize)]
struct LoginResponse {
    result: bool,
    error: Option<String>,
}

#[derive(Deserialize)]
struct ListResponse {
    list: Vec<ShareFixture>,
}

/// One revision of a fixture
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ShareFixture {
    /// The revision ID, which is needed for the download
    pub rid: u64,
    #[serde(rename = "fixture")]
    pub name: String,
    pub manufacturer: String,
    pub revision: String,
    /// The FixtureTypeID, which is the same for all revisions
    pub uuid: Option<String>,
    /// Size of the file in bytes
    #[serde(rename = "filesize")]
    pub file_size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ShareError {
    /// GDTF-Share can't be reached, or the answer can't be read
    Network(String),
    LoginFailed(String),
    /// For example with status 404, if there is no file with the revision ID
    Rejected { status: u16, answer: String },
}

impl From<reqwest::Error> for ShareError {
    fn from(error: reqwest::Error) -> Self {
        ShareError::Network(error.to_string())
    }
}

impl Display for ShareError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            ShareError::Network(reason) => write!(f, "Can't reach GDTF-Share: {}", reason),
            ShareError::LoginFailed(reason) => write!(f, "The login at GDTF-Share failed: {}", reason),
            ShareError::Rejected { status, answer } =>
                write!(f, "GDTF-Share rejected the request with status {}: {}", status, answer),
        }
    }
}

impl Error for ShareError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_entry_is_parsed() {
        let entry = |uuid: &str| format!(
            r#"{{"rid": 1, "fixture": "F", "manufacturer": "M", "revision": "R", "uuid": {uuid}, "filesize": 5, "modes": []}}"#
        );
        let json = format!(r#"{{"result": true, "list": [{}, {}]}}"#, entry(r#""ID""#), entry("null"));
        let list = serde_json::from_str::<ListResponse>(&json).unwrap().list;

        assert_eq!((list[0].rid, list[0].name.as_str(), list[0].uuid.as_deref()), (1, "F", Some("ID")));
        assert_eq!(list[1].uuid, None);
    }
}

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::fmt::Write as FmtWrite;
use std::fs::OpenOptions;
use std::io::{Cursor, Write as IoWrite};
use std::panic::{self, AssertUnwindSafe};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use bytes::Bytes;
use quick_xml::DeError;
use reqwest::blocking::Client;
use serde_json::Value;
use zip::ZipArchive;
use crate::gdtf_xml_scheme::Gdtf;
use crate::parsing_helpers::archive::{ArchiveError, Description};
use crate::parsing_helpers::verification::{Verify, VerificationRoots, VerifyWarning};

mod parsing_helpers;
mod gdtf_xml_scheme;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    run_gdtf_api_stress_test()
}

fn _parse_tmp_gdtf_folder() -> Result<(), Box<dyn Error>> {
    let xml = std::fs::read_to_string("/tmp/gdtf/description.xml")?;

    let gdtf = match Gdtf::from_xml(&xml) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("❌ PARSER-FEHLER!");
            eprintln!("📍 Exakter XML-Pfad: {}", err.path());
            eprintln!("💥 Grund: {}", err.into_inner());
            return Err("Deserialisierung fehlgeschlagen".into());
        }
    };

    println!("Hello, world!");
    println!("{:?}", gdtf);
    Ok(())
}

/// Number of fixtures that are downloaded and tested at the same time. More are faster, but also more load for GDTF-Share.
const WORKER_COUNT: usize = 8;
/// Same as the main thread. The default of 2 MiB for other threads could be too small for deeply nested fixtures.
const WORKER_STACK_SIZE: usize = 8 * 1024 * 1024;
const MAX_DOWNLOAD_ATTEMPTS: u32 = 3;

/// An entry of the fixture list from GDTF-Share
struct FixtureInfo {
    number: usize,
    rid: u64,
    /// Manufacturer@Name@Revision
    full_name: String,
}

impl FixtureInfo {
    /// None, if the entry has no revision ID
    fn from_json(number: usize, fixture: &Value) -> Option<Self> {
        let text = |key: &str| fixture.get(key).and_then(|v| v.as_str()).unwrap_or("Unknown");

        Some(Self {
            number,
            rid: fixture.get("rid")?.as_u64()?,
            full_name: format!("{}@{}@{}", text("manufacturer"), text("fixture"), text("revision")),
        })
    }

    fn url(&self) -> String {
        format!("https://fixturebuilder.gdtf-share.com/load/?rid={}", self.rid)
    }
}

/// Every worker has its own results, they are merged at the end
#[derive(Default)]
struct TestResults {
    downloaded: usize,
    unzipped: usize,
    parsed: usize,
    verified: usize,
    /// All errors with the same reason
    errors: HashMap<String, Vec<String>>,
    /// By revision ID
    warnings: BTreeMap<u64, Vec<VerifyWarning>>,
}

impl TestResults {
    fn merge(&mut self, other: Self) {
        self.downloaded += other.downloaded;
        self.unzipped += other.unzipped;
        self.parsed += other.parsed;
        self.verified += other.verified;
        self.warnings.extend(other.warnings);
        for (reason, errors) in other.errors {
            self.errors.entry(reason).or_default().extend(errors);
        }
    }

    fn add_error(&mut self, reason: String, full_error: String) {
        self.errors.entry(reason).or_default().push(full_error);
    }
}

/// The client is shared by all workers, so they also share the session cookie
struct Session {
    client: Client,
    last_login: Mutex<Instant>,
}

impl Session {
    fn login() -> Result<Self, Box<dyn Error>> {
        let client = Client::builder()
            .cookie_store(true)
            .timeout(Duration::from_secs(15)) // Timeout hinzugefügt, damit er bei Server-Lags nicht ewig hängt
            .build()?;
        perform_login(&client)?;

        Ok(Self { client, last_login: Mutex::new(Instant::now()) })
    }

    /// Does nothing, if another worker has already logged in again since the failed request was started
    fn renew(&self, request_start: Instant) {
        let mut last_login = self.last_login.lock().unwrap();
        if *last_login > request_start {
            return;
        }

        print_line("⚠️ Session abgelaufen? Versuche Re-Login...");
        match perform_login(&self.client) {
            Ok(()) => *last_login = Instant::now(),
            Err(e) => eprintln!("\n❌ Re-Login fehlgeschlagen: {}", e),
        }
    }

    fn fetch_fixtures(&self) -> Result<Vec<FixtureInfo>, Box<dyn Error>> {
        let response: Value = self.client.post("https://gdtf-share.com/apis/public/getList.php")
            .json(&serde_json::json!({}))
            .send()?
            .json()?;

        let Some(fixtures) = response.get("list").and_then(|v| v.as_array()) else {
            if let Some(obj) = response.as_object() {
                eprintln!("⚠️ API hat keine Fixture-Liste geliefert. Vorhandene Keys: {:?}", obj.keys());
            }
            return Err("Die JSON-Struktur entspricht nicht der Erwartung (kein Array in 'list').".into());
        };

        Ok(fixtures.iter().enumerate()
            .filter_map(|(i, fixture)| FixtureInfo::from_json(i + 1, fixture))
            .collect())
    }

    fn download(&self, fixture: &FixtureInfo) -> Option<Bytes> {
        for attempt in 1..=MAX_DOWNLOAD_ATTEMPTS {
            // Wir bremsen jeden Worker, um keinen IP-Bann zu riskieren
            thread::sleep(Duration::from_millis(300) * attempt);

            let start = Instant::now();
            let problem = match self.request_file(fixture.rid) {
                Ok(bytes) if bytes.starts_with(b"PK") => return Some(bytes),
                Ok(bytes) => {
                    let answer: String = String::from_utf8_lossy(&bytes).chars().take(500).collect();
                    if ["Session", "error", "false"].iter().any(|text| answer.contains(text)) {
                        self.renew(start);
                    }
                    answer
                }
                Err(e) => format!("Netzwerkfehler: {}", e),
            };

            if attempt == MAX_DOWNLOAD_ATTEMPTS {
                eprintln!("\r\x1b[2K❌ Kein ZIP erhalten für {} (RID: {}): {}", fixture.full_name, fixture.rid, problem);
            }
        }

        None
    }

    fn request_file(&self, rid: u64) -> Result<Bytes, reqwest::Error> {
        self.client.get("https://gdtf-share.com/apis/public/downloadFile.php")
            .query(&[("rid", rid)])
            .send()?
            .bytes()
    }
}

pub fn run_gdtf_api_stress_test() -> Result<(), Box<dyn Error>> {
    let session = Session::login()?;
    let fixtures = session.fetch_fixtures()?;
    println!("Got {} Fixtures", fixtures.len());

    let start = Instant::now();
    let results = test_all_fixtures(&session, &fixtures)?;

    print_summary(&results, fixtures.len(), start.elapsed());
    write_error_log(results.errors)?;
    write_warning_log(&results.warnings)?;

    Ok(())
}

fn test_all_fixtures(session: &Session, fixtures: &[FixtureInfo]) -> Result<TestResults, Box<dyn Error>> {
    let next_index = AtomicUsize::new(0);

    thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..WORKER_COUNT {
            workers.push(thread::Builder::new()
                .stack_size(WORKER_STACK_SIZE)
                .spawn_scoped(scope, || run_worker(session, fixtures, &next_index))?);
        }

        let mut results = TestResults::default();
        for worker in workers {
            results.merge(worker.join().map_err(|_| "Ein Worker ist abgestürzt")?);
        }
        Ok(results)
    })
}

/// Tests one fixture after the other, until all workers together have tested all of them
fn run_worker(session: &Session, fixtures: &[FixtureInfo], next_index: &AtomicUsize) -> TestResults {
    let mut results = TestResults::default();

    while let Some(fixture) = fixtures.get(next_index.fetch_add(1, Ordering::Relaxed)) {
        let Some(bytes) = session.download(fixture) else {
            continue;
        };
        results.downloaded += 1;

        // A panic should not destroy the results of all other fixtures
        let test = panic::catch_unwind(AssertUnwindSafe(|| test_fixture(fixture, bytes, &mut results)));
        if test.is_err() {
            results.add_error("Panic".into(), format!("❌ PANIC bei {}, ({})", fixture.full_name, fixture.url()));
        }
    }

    results
}

fn test_fixture(fixture: &FixtureInfo, bytes: Bytes, results: &mut TestResults) {
    let mut archive = match ZipArchive::new(Cursor::new(bytes)) {
        Ok(zip) => zip,
        Err(_) => {
            eprintln!("\r\x1b[2K❌ Ungültiges ZIP-Archiv bei {}", fixture.full_name);
            return;
        }
    };

    match Gdtf::from_archive(&mut archive) {
        Ok(gdtf) => {
            results.unzipped += 1;
            results.parsed += 1;
            verify_fixture(fixture, gdtf, &mut archive, results);
        }
        Err(ArchiveError::InvalidXml(err)) => {
            results.unzipped += 1;
            add_parser_error(fixture, err, &mut archive, results);
        }
        Err(e) => eprintln!("\r\x1b[2K❌ description.xml nicht lesbar in RID {}: {}", fixture.rid, e),
    }
}

fn add_parser_error(
    fixture: &FixtureInfo, err: serde_path_to_error::Error<DeError>, archive: &mut ZipArchive<Cursor<Bytes>>,
    results: &mut TestResults
) {
    let path = err.path().to_string();
    let reason = err.into_inner().to_string();
    let xml_data = Description::read(archive).map(|description| description.xml).unwrap_or_default();

    let full_error = format!(
        "❌ PARSER-CRASH bei {}, ({})\n📍 Pfad: {}\n💥 Grund: {}\n📄 XML-Kontext um das Problem:\n{}",
        fixture.full_name, fixture.url(), path, reason, get_xml_error_context(&xml_data, &path)
    );
    results.add_error(reason, full_error);
}

fn verify_fixture(
    fixture: &FixtureInfo, mut gdtf: Gdtf, archive: &mut ZipArchive<Cursor<Bytes>>, results: &mut TestResults
) {
    match gdtf.verify(&mut VerificationRoots::new(), archive) {
        Ok(warnings) => {
            results.verified += 1;
            results.warnings.insert(fixture.rid, warnings);
            print_line(&format!("✅ Nr {} Erfolgreich: {} (RID: {})", fixture.number, fixture.full_name, fixture.rid));
        }
        Err(e) => results.add_error("Verification-error".into(), format!(
            "❌ Verifier-CRASH bei {}, ({})\n Grund: {}", fixture.full_name, fixture.url(), e
        )),
    }
}

/// Replaces the current line of the terminal
fn print_line(text: &str) {
    print!("\r\x1b[2K{}", text);
    let _ = std::io::stdout().flush();
}

fn print_summary(results: &TestResults, fixture_count: usize, duration: Duration) {
    let percent = |part: usize, whole: usize| part as f64 / whole as f64 * 100.0;
    let TestResults { downloaded, unzipped, parsed, verified, .. } = *results;

    println!("\n\n📊 TESTABSCHLUSS nach {} Minuten:", duration.as_secs() / 60);
    println!("Gesamtzahl versuchter Fixtures:       {}", fixture_count);
    println!("📥 Erfolgreich heruntergeladen:        {} ({}%)", downloaded, percent(downloaded, fixture_count));
    println!("📦 Erfolgreich entpackt:               {} ({}% der Downloads)", unzipped, percent(unzipped, downloaded));
    println!("✅ Fehlerfrei geparst:                 {} ({}% der entpackten XMLs)", parsed, percent(parsed, unzipped));
    println!("✅ Erfolgreich verifiziert:            {} ({}% der geparsten GDTFs)", verified, percent(verified, parsed));
    println!("🏆 Gesamterfolgsquote                  {}%\n", percent(verified, fixture_count));
}

fn write_error_log(errors: HashMap<String, Vec<String>>) -> Result<(), Box<dyn Error>> {
    if errors.is_empty() {
        return Ok(());
    }

    let mut log_file = OpenOptions::new().create(true).append(true).open("parser_errors.log")?;
    writeln!(log_file, "🚨 AGGREGIERTE PARSER-FEHLER (Nach Häufigkeit sortiert):")?;

    let mut sorted_errors: Vec<_> = errors.into_iter().collect();
    sorted_errors.sort_by_key(|(_, full_errors)| Reverse(full_errors.len()));

    for (reason, full_errors) in sorted_errors {
        writeln!(log_file, "  - {}x: {}", full_errors.len(), reason)?;
        writeln!(log_file, "    Beispiele: ")?;
        writeln!(log_file, "{}\n\n\n\n", full_errors.join("\n\n"))?;
    }

    Ok(())
}

fn write_warning_log(warnings: &BTreeMap<u64, Vec<VerifyWarning>>) -> Result<(), Box<dyn Error>> {
    if warnings.is_empty() {
        return Ok(());
    }

    let mut log_file = OpenOptions::new().create(true).append(true).open("verify_warnings.log")?;
    writeln!(log_file, "🚨 WARNUNGEN (Nach RID sortiert):")?;

    for (rid, warnings) in warnings {
        writeln!(log_file, "Warnings for RID {} (https://fixturebuilder.gdtf-share.com/load/?rid={})", rid, rid)?;
        for warning in warnings {
            writeln!(log_file, "{}", warning)?;
        }
        writeln!(log_file, "\n\n\n\n")?;
    }

    Ok(())
}

fn get_xml_error_context(xml_data: &str, err_path: &str) -> String {
    let target_tag = err_path.split('.').last().unwrap_or("");

    let mut output = String::new();

    let lines: Vec<&str> = xml_data.lines().collect();

    for (i, line) in lines.iter().enumerate() {
        if !target_tag.is_empty() && line.contains(target_tag) {
            let start = i.saturating_sub(3);
            let end = (i + 4).min(lines.len());

            for idx in start..end {
                let marker = if idx == i { "--> " } else { "    " };
                writeln!(output, "{}{:4}: {}", marker, idx + 1, lines[idx]).unwrap();
            }

            break;
        }
    }

    output
}

fn perform_login(client: &Client) -> Result<(), Box<dyn std::error::Error>> {
    let login_payload = serde_json::json!({
        "user": "Bugmenot",
        "password": "1234567"
    });

    let login_res: Value = client.post("https://gdtf-share.com/apis/public/login.php")
        .json(&login_payload)
        .send()?
        .json()?;

    if !login_res.get("result").and_then(|v| v.as_bool()).unwrap_or(false) {
        return Err("FATAL: API-Login fehlgeschlagen. Credentials prüfen!".into());
    } else {
        if let Some(notice) = login_res.get("notice").and_then(|v| v.as_str()) {
            println!("Login Notice: {}", notice);
        }
    }
    Ok(())
}
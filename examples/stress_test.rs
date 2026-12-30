use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::error::Error;
use std::fmt::Write as FmtWrite;
use std::fs::OpenOptions;
use std::io::{Cursor, Read, Write as IoWrite};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use bytes::Bytes;
use xml_test::{GdtfError, GdtfFile, VerifyWarning};
use xml_test::gdtf_share::{GdtfShare, ShareFixture};
use zip::ZipArchive;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    run_gdtf_api_stress_test()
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
    fn new(number: usize, fixture: &ShareFixture) -> Self {
        Self {
            number,
            rid: fixture.rid,
            full_name: format!("{}@{}@{}", fixture.manufacturer, fixture.name, fixture.revision),
        }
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

fn download(share: &GdtfShare, fixture: &FixtureInfo) -> Option<Bytes> {
    for attempt in 1..=MAX_DOWNLOAD_ATTEMPTS {
        // Wir bremsen jeden Worker, um keinen IP-Bann zu riskieren
        thread::sleep(Duration::from_millis(300) * attempt);

        match share.download(fixture.rid) {
            Ok(bytes) => return Some(bytes),
            Err(e) if attempt == MAX_DOWNLOAD_ATTEMPTS =>
                eprintln!("\r\x1b[2K❌ Download fehlgeschlagen für {} (RID: {}): {}", fixture.full_name, fixture.rid, e),
            Err(_) => {}
        }
    }

    None
}

pub fn run_gdtf_api_stress_test() -> Result<(), Box<dyn Error>> {
    let share = GdtfShare::login("Bugmenot", "1234567")?;
    let fixtures: Vec<_> = share.list()?.iter().enumerate()
        .map(|(i, fixture)| FixtureInfo::new(i + 1, fixture))
        .collect();
    println!("Got {} Fixtures", fixtures.len());

    let start = Instant::now();
    let results = test_all_fixtures(&share, &fixtures)?;

    print_summary(&results, fixtures.len(), start.elapsed());
    write_error_log(results.errors)?;
    write_warning_log(&results.warnings)?;

    Ok(())
}

fn test_all_fixtures(share: &GdtfShare, fixtures: &[FixtureInfo]) -> Result<TestResults, Box<dyn Error>> {
    let next_index = AtomicUsize::new(0);

    thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..WORKER_COUNT {
            workers.push(thread::Builder::new()
                .stack_size(WORKER_STACK_SIZE)
                .spawn_scoped(scope, || run_worker(share, fixtures, &next_index))?);
        }

        let mut results = TestResults::default();
        for worker in workers {
            results.merge(worker.join().map_err(|_| "Ein Worker ist abgestürzt")?);
        }
        Ok(results)
    })
}

/// Tests one fixture after the other, until all workers together have tested all of them
fn run_worker(share: &GdtfShare, fixtures: &[FixtureInfo], next_index: &AtomicUsize) -> TestResults {
    let mut results = TestResults::default();

    while let Some(fixture) = fixtures.get(next_index.fetch_add(1, Ordering::Relaxed)) {
        let Some(bytes) = download(share, fixture) else {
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
    let result = GdtfFile::from_bytes(bytes.clone());

    if let Err(GdtfError::Unreadable(reason)) = &result {
        eprintln!("\r\x1b[2K❌ Datei nicht lesbar in RID {}: {}", fixture.rid, reason);
        return;
    }
    results.unzipped += 1;

    match result {
        Ok(file) => {
            results.parsed += 1;
            results.verified += 1;
            results.warnings.insert(fixture.rid, file.warnings().to_vec());
            print_line(&format!("✅ Nr {} Erfolgreich: {} (RID: {})", fixture.number, fixture.full_name, fixture.rid));
        }
        Err(GdtfError::VerificationFailed(reason)) => {
            results.parsed += 1;
            results.add_error("Verification-error".into(), format!(
                "❌ Verifier-CRASH bei {}, ({})\n Grund: {}", fixture.full_name, fixture.url(), reason
            ));
        }
        Err(GdtfError::InvalidXml { path, reason }) => add_parser_error(fixture, &path, reason, bytes, results),
        Err(GdtfError::Unreadable(_)) => {}
    }
}

fn add_parser_error(fixture: &FixtureInfo, path: &str, reason: String, bytes: Bytes, results: &mut TestResults) {
    let full_error = format!(
        "❌ PARSER-CRASH bei {}, ({})\n📍 Pfad: {}\n💥 Grund: {}\n📄 XML-Kontext um das Problem:\n{}",
        fixture.full_name, fixture.url(), path, reason, get_xml_error_context(&read_description(bytes), path)
    );
    results.add_error(reason, full_error);
}

/// Only for the error message, so problems are ignored
fn read_description(bytes: Bytes) -> String {
    let mut data = Vec::new();
    if let Ok(mut archive) = ZipArchive::new(Cursor::new(bytes)) && let Ok(mut file) = archive.by_name("description.xml") {
        let _ = file.read_to_end(&mut data);
    }

    String::from_utf8_lossy(&data).into_owned()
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

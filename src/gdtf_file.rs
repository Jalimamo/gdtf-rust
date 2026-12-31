use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::io::Cursor;
use bytes::Bytes;
use zip::ZipArchive;
use crate::gdtf_xml_scheme::{FixtureType, Gdtf};
use crate::parsing_helpers::archive::ArchiveError;
use crate::parsing_helpers::resources::{Resource, ResourceError, ResourceType};
use crate::parsing_helpers::verification::{VerificationRoots, Verify, VerifyWarning};

/// A verified GDTF file. It is read-only, so the content always stays valid.
pub struct GdtfFile {
    gdtf: Gdtf,
    warnings: Vec<VerifyWarning>,
    archive: ZipArchive<Cursor<Bytes>>,
}

impl GdtfFile {
    /// Reads and verifies the content of a .gdtf file
    pub fn from_bytes(bytes: impl Into<Bytes>) -> Result<Self, GdtfError> {
        let mut archive = ZipArchive::new(Cursor::new(bytes.into()))
            .map_err(|e| GdtfError::Unreadable(format!("Can't open the archive: {}", e)))?;
        let mut gdtf = Gdtf::from_archive(&mut archive)?;
        let warnings = gdtf.verify(&mut VerificationRoots::new(), &mut archive)
            .map_err(GdtfError::VerificationFailed)?;

        Ok(Self { gdtf, warnings, archive })
    }

    pub fn gdtf(&self) -> &Gdtf {
        &self.gdtf
    }

    pub fn fixture_type(&self) -> &FixtureType {
        &self.gdtf.fixture_type
    }

    /// Everything that is wrong in the file, but could be corrected or ignored
    pub fn warnings(&self) -> &[VerifyWarning] {
        &self.warnings
    }

    /// Reads all files that belong to the resource, for example one 3D model for each level of detail
    pub fn read_resource<T: ResourceType>(&self, resource: &Resource<T>) -> Result<Vec<Vec<u8>>, ResourceError> {
        // Reading needs a mutable archive. The clone is cheap, because it shares the data.
        resource.get_file(&mut self.archive.clone())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum GdtfError {
    /// It is no ZIP archive, or it contains no readable description.xml
    Unreadable(String),
    /// The description.xml doesn't have the structure of a GDTF
    InvalidXml { path: String, reason: String },
    /// The content is contradictory or incomplete
    VerificationFailed(String),
}

impl Display for GdtfError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            GdtfError::Unreadable(reason) => write!(f, "{}", reason),
            GdtfError::InvalidXml { path, reason } => write!(f, "Invalid description.xml at {}: {}", path, reason),
            GdtfError::VerificationFailed(reason) => write!(f, "Verification failed: {}", reason),
        }
    }
}

impl Error for GdtfError {}

impl From<ArchiveError> for GdtfError {
    fn from(error: ArchiveError) -> Self {
        match error {
            ArchiveError::InvalidXml(e) => {
                let path = e.path().to_string();
                GdtfError::InvalidXml { path, reason: e.into_inner().to_string() }
            }
            other => GdtfError::Unreadable(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn load(files: &[(&str, &str)]) -> Result<GdtfFile, GdtfError> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in files {
            writer.start_file(*name, SimpleFileOptions::default()).unwrap();
            writer.write_all(content.as_bytes()).unwrap();
        }
        GdtfFile::from_bytes(writer.finish().unwrap().into_inner())
    }

    fn description(geometries: &str) -> String {
        format!(r#"<GDTF DataVersion="1.2"><FixtureType Name="Test" Manufacturer="M" FixtureTypeID="id" Thumbnail="thumb">
            <AttributeDefinitions><FeatureGroups/><Attributes/></AttributeDefinitions>
            <Geometries>{geometries}</Geometries><DMXModes/></FixtureType></GDTF>"#)
    }

    #[test]
    fn valid_file_is_loaded_with_its_resources() {
        let file = load(&[("description.xml", &description("")), ("thumb.png", "image")]).unwrap();
        let thumbnail = file.fixture_type().thumbnail.as_ref().unwrap();

        assert_eq!(file.fixture_type().name, "Test");
        assert_eq!(file.read_resource(thumbnail), Ok(vec![b"image".to_vec()]));
        assert!(file.warnings().is_empty());
    }

    #[test]
    fn errors_name_the_failed_step() {
        assert!(matches!(GdtfFile::from_bytes("no zip").err(), Some(GdtfError::Unreadable(_))));
        assert!(matches!(load(&[("other.xml", "")]).err(), Some(GdtfError::Unreadable(_))));
        assert!(matches!(load(&[("description.xml", "<GDTF/>")]).err(), Some(GdtfError::InvalidXml { .. })));

        let duplicate = description(r#"<Geometry Name="A"/><Geometry Name="A"/>"#);
        assert!(matches!(load(&[("description.xml", &duplicate)]).err(), Some(GdtfError::VerificationFailed(_))));
    }
}

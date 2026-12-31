use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::io::{self, Cursor, Read};
use bytes::Bytes;
use quick_xml::DeError;
use zip::ZipArchive;
use zip::result::ZipError;

#[derive(Debug)]
pub enum ArchiveError {
    /// The archive has no description.xml, or it can't be opened
    NoDescription(ZipError),
    /// The description.xml is damaged
    Unreadable(io::Error),
    InvalidXml(serde_path_to_error::Error<DeError>),
}

impl Display for ArchiveError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            ArchiveError::NoDescription(e) => write!(f, "Can't open the description.xml: {}", e),
            ArchiveError::Unreadable(e) => write!(f, "Can't read the description.xml: {}", e),
            ArchiveError::InvalidXml(e) => write!(f, "Can't parse the description.xml: {}", e),
        }
    }
}

impl Error for ArchiveError {}

/// The content of a description.xml
pub struct Description {
    pub xml: String,
    pub has_wrong_checksum: bool,
}

impl Description {
    //Deviation: Some fixtures have a wrong checksum, because it was only calculated for the first N bytes, where N is the
    //number of characters. The content is complete, so only the verification warns about it.
    pub fn read(archive: &mut ZipArchive<Cursor<Bytes>>) -> Result<Self, ArchiveError> {
        let mut file = archive.by_name("description.xml").map_err(ArchiveError::NoDescription)?;
        let size = file.size();
        let mut data = Vec::new();

        // The checksum is compared after everything has been read, so all of the data is already there
        let has_wrong_checksum = match file.read_to_end(&mut data) {
            Ok(_) => false,
            Err(e) if e.kind() == io::ErrorKind::InvalidData && data.len() as u64 == size => true,
            Err(e) => return Err(ArchiveError::Unreadable(e)),
        };

        let xml = String::from_utf8(data)
            .map_err(|e| ArchiveError::Unreadable(io::Error::new(io::ErrorKind::InvalidData, e)))?;
        Ok(Self { xml, has_wrong_checksum })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
    use crate::gdtf_xml_scheme::Gdtf;
    use crate::parsing_helpers::verification::{VerificationRoots, VerifySelf};

    const XML: &str = r#"<GDTF DataVersion="1.2"><FixtureType Name="3° Beam" Manufacturer="Test" FixtureTypeID="id">
        <AttributeDefinitions><FeatureGroups/><Attributes/></AttributeDefinitions><Geometries/><DMXModes/>
    </FixtureType></GDTF>"#;

    fn zip(name: &str, content: &str) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer.start_file(name, SimpleFileOptions::default().compression_method(CompressionMethod::Stored)).unwrap();
        writer.write_all(content.as_bytes()).unwrap();
        writer.finish().unwrap().into_inner()
    }

    fn replace(data: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
        let mut result = data.to_vec();
        for i in 0..=data.len() - old.len() {
            if &data[i..i + old.len()] == old {
                result[i..i + old.len()].copy_from_slice(new);
            }
        }
        result
    }

    fn open(zip: Vec<u8>) -> ZipArchive<Cursor<Bytes>> {
        ZipArchive::new(Cursor::new(Bytes::from(zip))).unwrap()
    }

    fn read_warnings(zip: Vec<u8>) -> Vec<String> {
        let mut gdtf = Gdtf::from_archive(&mut open(zip)).unwrap();
        assert_eq!(gdtf.fixture_type.name, "3° Beam");
        let warnings = gdtf.verify_self(&mut VerificationRoots::new()).unwrap();
        warnings.iter().map(|warning| warning.to_string()).collect()
    }

    #[test]
    fn wrong_checksum_causes_a_warning() {
        let valid = zip("description.xml", XML);
        let checksum = open(valid.clone()).by_name("description.xml").unwrap().crc32().to_le_bytes();
        let wrong_checksum = replace(&valid, &checksum, &[1, 2, 3, 4]);

        assert!(read_warnings(valid).is_empty());
        let warnings = read_warnings(wrong_checksum);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("wrong checksum"), "{}", warnings[0]);
    }

    #[test]
    fn missing_or_invalid_description_is_rejected() {
        let error = |zip: Vec<u8>| Gdtf::from_archive(&mut open(zip)).err().unwrap();

        assert!(matches!(error(zip("other.xml", XML)), ArchiveError::NoDescription(_)));
        assert!(matches!(error(zip("description.xml", "<GDTF/>")), ArchiveError::InvalidXml(_)));
        let invalid_utf8 = replace(&zip("description.xml", XML), "°".as_bytes(), &[0xFF, 0xFF]);
        assert!(matches!(error(invalid_utf8), ArchiveError::Unreadable(_)));
    }
}

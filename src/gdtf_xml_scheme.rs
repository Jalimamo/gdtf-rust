 pub mod attribute_definitions; pub mod wheels; pub mod physical_descriptions; pub mod models; pub mod geometries;
pub mod dmx_modes; pub mod revisions; pub mod fixture_type_presets; pub mod supported_protocols;

use zip::ZipArchive;
use std::io::Cursor;
use bytes::Bytes;
use crate::parsing_helpers::*;
use quick_xml::DeError;
use serde::Deserialize;
use gdtf_derive::GdtfVerify;
use crate::gdtf_xml_scheme::attribute_definitions::AttributeDefinitions;
use crate::gdtf_xml_scheme::dmx_modes::{DMXMode, DMXModes};
use crate::gdtf_xml_scheme::fixture_type_presets::FTPresets;
use crate::gdtf_xml_scheme::geometries::Geometries;
use crate::gdtf_xml_scheme::models::Models;
use crate::gdtf_xml_scheme::physical_descriptions::PhysicalDescriptions;
use crate::gdtf_xml_scheme::revisions::{merge_revisions, Revisions};
use crate::gdtf_xml_scheme::supported_protocols::Protocols;
use crate::gdtf_xml_scheme::wheels::Wheels;
use crate::parsing_helpers::archive::{ArchiveError, Description};
use crate::parsing_helpers::resources::{Resource, RootPNG};
use crate::parsing_helpers::verification::{Verify, VerifySelf};

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[serde(rename = "GDTF")]
#[verify(verify_self)]
pub struct Gdtf {
    #[serde(rename = "@DataVersion")]
    pub data_version: DataVersion,
    #[serde(rename = "FixtureType")]
    pub fixture_type: FixtureType,

    /// Paths of everything in the XML that we don't know. Filled by `from_xml`, the verification warns about them.
    #[serde(skip)]
    pub unknown_fields: Vec<String>,

    /// Whether the checksum of the description.xml is wrong. Filled by `from_archive`, the verification warns about it.
    #[serde(skip)]
    pub has_wrong_checksum: bool,
}

impl Gdtf {
    /// Reads and parses the description.xml of a GDTF file, but doesn't verify it
    pub(crate) fn from_archive(archive: &mut ZipArchive<Cursor<Bytes>>) -> Result<Self, ArchiveError> {
        let Description { xml, has_wrong_checksum } = Description::read(archive)?;
        let gdtf = Self::from_xml(&xml).map_err(ArchiveError::InvalidXml)?;

        Ok(Self { has_wrong_checksum, ..gdtf })
    }

    /// Parses the content of a description.xml. Unknown fields are collected instead of causing an error.
    pub(crate) fn from_xml(xml: &str) -> Result<Self, serde_path_to_error::Error<DeError>> {
        let mut xml_deserializer = quick_xml::de::Deserializer::from_str(xml);
        let mut track = serde_path_to_error::Track::new();
        let deserializer = serde_path_to_error::Deserializer::new(&mut xml_deserializer, &mut track);

        let mut unknown_fields = Vec::new();
        let result: Result<Self, DeError> = serde_ignored::deserialize(deserializer, |path| {
            unknown_fields.push(path.to_string());
        });

        match result {
            Ok(gdtf) => Ok(Self { unknown_fields, ..gdtf }),
            Err(error) => Err(serde_path_to_error::Error::new(track.path(), error)),
        }
    }
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[verify(verify_self, push_to_roots = update)]
pub struct FixtureType {
    #[serde(rename = "@Name")]
    pub name: String,

    #[serde(rename = "@ShortName", deserialize_with = "empty_string_as_none", default)]
    pub short_name: Option<String>,

    #[serde(rename = "@LongName", deserialize_with = "empty_string_as_none", default)]
    pub long_name: Option<String>,

    #[serde(rename = "@Manufacturer")]
    pub manufacturer: String,

    #[serde(rename = "@Description", deserialize_with = "empty_string_as_none", default)]
    pub description: Option<String>,

    #[serde(rename = "@FixtureTypeID")]
    pub fixture_type_id: String,

    #[serde(rename = "@Thumbnail", deserialize_with = "empty_resource_as_none", default)]
    pub thumbnail: Option<Resource<RootPNG>>,

    #[serde(rename = "@ThumbnailOffsetX")]
    pub thumbnail_offset_x: Option<Int>,

    #[serde(rename = "@ThumbnailOffsetY")]
    pub thumbnail_offset_y: Option<Int>,

    #[serde(rename = "@RefFT", deserialize_with = "empty_string_as_none", default)]
    pub ref_ft: Option<String>,

    #[serde(rename = "@CanHaveChildren", deserialize_with = "yes_no_bool", default)]
    pub can_have_children: bool,



    #[serde(rename = "AttributeDefinitions")]
    pub attribute_definitions: AttributeDefinitions,

    #[serde(rename = "Wheels", default)]
    pub wheels: Option<Wheels>,

    #[serde(rename = "PhysicalDescriptions", default)]
    pub physical_descriptions: Option<PhysicalDescriptions>,

    #[serde(rename = "Models", default)]
    pub models: Option<Models>,

    #[serde(rename = "Geometries")]
    pub geometries: Geometries,

    #[serde(rename = "DMXModes")]
    pub dmx_modes: DMXModes,

    #[serde(rename = "Revisions", default, deserialize_with = "merge_revisions")]
    pub revisions: Option<Revisions>,

    #[serde(rename = "FTPresets", default)]
    pub ft_presets: Option<FTPresets>,

    #[serde(rename = "Protocols", default)]
    pub protocols: Option<Protocols>,
}

impl FixtureType {
    /// The DMX mode with exactly this name
    pub fn mode(&self, name: &str) -> Option<&DMXMode> {
        self.dmx_modes.modes.iter().find(|mode| mode.name.as_str() == name)
    }
}

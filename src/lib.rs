//! Reads and verifies GDTF files.
//!
//! ```no_run
//! use gdtf_parser::GdtfFile;
//!
//! let file = GdtfFile::from_bytes(std::fs::read("fixture.gdtf")?)?;
//!
//! for warning in file.warnings() {
//!     println!("{warning}");
//! }
//! for mode in &file.fixture_type().dmx_modes.modes {
//!     println!("{}", mode.name.as_str());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Features
//! - `gdtf-share`: Lists and downloads the fixtures of [GDTF-Share](https://gdtf-share.com), see `gdtf_share`

pub mod gdtf_xml_scheme;
mod gdtf_file;
mod parsing_helpers;

#[cfg(feature = "gdtf-share")]
pub mod gdtf_share;

pub use gdtf_file::{GdtfError, GdtfFile};
pub use parsing_helpers::mode_channels::ChannelInstance;
pub use parsing_helpers::resources::ResourceError;
pub use parsing_helpers::verification::VerifyWarning;

/// The types of the values in the [`gdtf_xml_scheme`]
pub mod data_types {
    pub use crate::parsing_helpers::{
        ArrayOf2Float, ArrayOfColorCie, BeamType, Ces, ColorCie, DMXAddress, DMXBreak, DMXOffset, DMXRelationType,
        DataVersion, DmxValue, Float, FuseRating, GdtfDate, Gender, HighlightValue, Int, InterpolationType, LampType,
        LaserColorType, Matrix, Percentage, PhysicalUnit, PrimitiveModelType, RespondToMaster, Rotation, SemiUniqueBreak,
        StructureCrossSectionType, StructureType, SubPhysicalUnitType, SupportType, Uint, Vector3,
        WiringObjectComponentType, WiringOrientation, DMX_UNIVERSE_SIZE,
    };
    pub use crate::parsing_helpers::names_and_references::{
        GeometryNameReference, ModeMasterNodePath, ModeMasterObject, ModelReference, Name, NodePath, OptionalModelReference,
        OptionalNodePath, TopLevelGeometryNameReference, TopLevelGeometryType,
    };
    pub use crate::parsing_helpers::resources::{Model3DFile, Resource, RootPNG, TextureFile, WheelPNG};
    pub use crate::parsing_helpers::verification::InitAtVerification;
}

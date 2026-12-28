use serde::{Deserialize, Deserializer};
use zip::ZipArchive;
use std::io::Cursor;
use gdtf_derive::GdtfVerify;
use crate::parsing_helpers::{GdtfDate, Uint, zero_as_none, empty_string_as_none};
use crate::parsing_helpers::verification::{Verify, VerifySelf};


#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[verify(verify_self)]
pub struct Revisions {
    #[serde(rename = "Revision", default)]
    pub revisions: Vec<Revision>,

    /// How many Revisions nodes were merged into this one
    #[serde(skip)]
    pub merged_nodes: u32,
}

//Deviation: Some fixtures have more than one Revisions node. The verification warns about it.
pub fn merge_revisions<'de, D>(deserializer: D) -> Result<Option<Revisions>, D::Error> where D: Deserializer<'de> {
    let blocks = Vec::<Revisions>::deserialize(deserializer)?;

    Ok(blocks.into_iter().reduce(|mut merged, block| {
        merged.revisions.extend(block.revisions);
        merged.merged_nodes += 1;
        merged
    }))
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
pub struct Revision {
    #[serde(rename = "@Text")]
    pub text: String,
    #[serde(rename = "@Date")]
    pub date: GdtfDate,
    #[serde(rename = "@UserID", default, deserialize_with = "zero_as_none")]
    pub user_id: Option<Uint>,
    #[serde(rename = "@ModifiedBy", default, deserialize_with = "empty_string_as_none")]
    pub modified_by: Option<String>,
}
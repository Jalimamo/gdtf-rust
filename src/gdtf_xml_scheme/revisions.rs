use serde::{Deserialize, Deserializer};
use zip::ZipArchive;
use std::io::Cursor;
use gdtf_derive::GdtfVerify;
use crate::parsing_helpers::{GdtfDate, Uint, empty_string_as_none};
use crate::parsing_helpers::verification::{Verify, VerifySelf};


#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[verify(verify_self)]
#[serde(from = "RawRevisions")]
pub struct Revisions {
    pub revisions: Vec<Revision>,

    /// How many Revisions nodes were merged into this one
    pub merged_nodes: u32,

    /// Why revisions were discarded, one entry for each of them
    pub(crate) discarded: Vec<String>,
}

#[derive(Deserialize)]
struct RawRevisions {
    #[serde(rename = "Revision", default)]
    revisions: Vec<RawRevision>,
}

//Deviation: Some fixtures have revisions with an invalid date or UserID. They are only informative, so they are
//discarded instead of rejecting the fixture. The verification warns about it.
impl From<RawRevisions> for Revisions {
    fn from(raw: RawRevisions) -> Self {
        let mut revisions = Vec::new();
        let mut discarded = Vec::new();

        for revision in raw.revisions {
            match Revision::try_from(revision) {
                Ok(revision) => revisions.push(revision),
                Err(problem) => discarded.push(problem),
            }
        }

        Self { revisions, merged_nodes: 0, discarded }
    }
}

//Deviation: Some fixtures have more than one Revisions node. The verification warns about it.
pub(crate) fn merge_revisions<'de, D>(deserializer: D) -> Result<Option<Revisions>, D::Error> where D: Deserializer<'de> {
    let blocks = Vec::<Revisions>::deserialize(deserializer)?;

    Ok(blocks.into_iter().reduce(|mut merged, block| {
        merged.revisions.extend(block.revisions);
        merged.discarded.extend(block.discarded);
        merged.merged_nodes += 1;
        merged
    }))
}

#[derive(Debug, Clone, GdtfVerify)]
pub struct Revision {
    pub text: String,
    pub date: GdtfDate,
    pub user_id: Option<Uint>,
    pub modified_by: Option<String>,
}

#[derive(Deserialize)]
struct RawRevision {
    #[serde(rename = "@Text")]
    text: String,
    #[serde(rename = "@Date", default)]
    date: String,
    #[serde(rename = "@UserID", default, deserialize_with = "empty_string_as_none")]
    user_id: Option<String>,
    #[serde(rename = "@ModifiedBy", default, deserialize_with = "empty_string_as_none")]
    modified_by: Option<String>,
}

impl TryFrom<RawRevision> for Revision {
    type Error = String;

    fn try_from(raw: RawRevision) -> Result<Self, String> {
        let date = raw.date.parse()
            .map_err(|e| format!("Revision '{}' has the invalid Date '{}': {}", raw.text, raw.date, e))?;
        let user_id = raw.user_id.as_deref().map(str::parse::<Uint>).transpose()
            .map_err(|e| format!(
                "Revision '{}' has the invalid UserID '{}': {}", raw.text, raw.user_id.as_deref().unwrap_or_default(), e
            ))?;

        Ok(Self { text: raw.text, date, user_id: user_id.filter(|id| *id != 0), modified_by: raw.modified_by })
    }
}

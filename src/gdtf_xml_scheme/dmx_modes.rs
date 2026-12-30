use crate::gdtf_xml_scheme::attribute_definitions::{Attribute, SubPhysicalUnit};
use crate::gdtf_xml_scheme::physical_descriptions::{ColorSpace, DmxProfile, Emitter, Filter, Gamut};
use crate::gdtf_xml_scheme::wheels::Wheel;
use crate::parsing_helpers::defaults::{
    default_channel_function_dmx_from, default_channel_function_physical_from, default_channel_function_physical_to,
    default_channel_function_real_acceleration, default_channel_function_real_fader, default_channel_set_from,
    default_dmx_break, default_dmx_change_time_limit, default_dmx_offset, default_ft_macro_step_duration,
    default_highlight_value, default_mib_fade, default_snap, default_top_level_geometry_name,
};
use crate::parsing_helpers::names_and_references::{
    GeometryNameReference, ModeMasterNodePath, Name, Named, NodePath, OptionalNodePath, TopLevelGeometryNameReference,
};
use crate::parsing_helpers::verification::{InitAtVerification, Verify, VerifySelf};
use crate::parsing_helpers::{
    DMXBreak, DMXOffset, DMXRelationType, DmxValue, Float, HighlightValue, Int, RespondToMaster, empty_name_as_none,
    empty_string_as_none, yes_no_bool,
};
use gdtf_derive::GdtfVerify;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::Cursor;
use std::ops::RangeInclusive;
use zip::ZipArchive;

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[verify(verify_self, uniqueness = modes)]
pub struct DMXModes {
    #[serde(rename = "DMXMode", default)]
    pub modes: Vec<DMXMode>
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[verify(verify_self, push_to_roots)]
pub struct DMXMode {
    #[serde(rename = "@Name")]
    pub name: Name,
    #[serde(rename = "@Description", default, deserialize_with = "empty_string_as_none")]
    pub description: Option<String>,
    //Deviation: Some fixtures don't define the geometry. The verification replaces the empty name, if possible
    #[serde(rename = "@Geometry", default = "default_top_level_geometry_name")]
    pub geometry: TopLevelGeometryNameReference,

    #[serde(rename = "DMXChannels")]
    pub dmx_channels: DMXChannels,
    #[serde(rename = "Relations", default)]
    pub relations: Option<DMXRelations>,
    #[serde(rename = "FTMacros", default)]
    pub ft_macros: Option<FTMacros>,
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[verify(verify_self)]
pub struct DMXChannels {
    //Deviation: FUCK ACME FUCK ACME FUCK ACME FUCK ACME!!!!!
    #[serde(rename = "DMXChannel", default)]
    pub dmx_channels: Vec<DMXChannel>
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[verify(verify_self, push_to_roots)]
pub struct DMXChannel {
    #[serde(rename = "@DMXBreak", default = "default_dmx_break")]
    pub dmx_break: DMXBreak,
    #[serde(rename = "@Offset", default = "default_dmx_offset")]
    pub offset: DMXOffset,
    #[serde(rename = "@InitialFunction")]
    pub initial_function: InitAtVerification<NodePath<ChannelFunction>>,
    /// Only used in GDTF 1.0. In later versions, every channel function has its own default.
    #[serde(rename = "@Default", default)]
    pub default: Option<DmxValue>,
    #[serde(rename = "@Highlight", default = "default_highlight_value")]
    pub highlight: HighlightValue,
    #[serde(rename = "@Geometry")]
    pub geometry: GeometryNameReference,

    #[serde(rename = "LogicalChannel", default)]
    pub logical_channels: Vec<LogicalChannel>,
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[verify(verify_self, uniqueness = channel_functions)]
pub struct LogicalChannel {
    #[serde(rename = "@Attribute")]
    pub attribute: NodePath<Attribute>,
    #[serde(rename = "@Snap", default = "default_snap", deserialize_with = "yes_no_bool")]
    pub snap: bool,
    #[serde(rename = "@Master", default)]
    pub respond_to_master: RespondToMaster,
    #[serde(rename = "@MibFade", default = "default_mib_fade")]
    pub mib_fade: Float,
    #[serde(rename = "@DMXChangeTimeLimit", default = "default_dmx_change_time_limit")]
    pub dmx_change_time_limit: Float,

    /// Only the functions from the file. Use `slots` to also get the gaps between them.
    #[serde(rename = "ChannelFunction", default)]
    pub channel_functions: Vec<ChannelFunction>,

    /// Not part of the XML, set by the verification
    #[serde(skip)]
    pub(crate) gaps: Vec<FunctionGap>,
}

impl LogicalChannel {
    /// All functions, followed by all gaps in which no function is active. The gaps are only known after the verification.
    pub fn slots(&self) -> impl Iterator<Item = FunctionSlot<'_>> {
        self.channel_functions.iter().map(FunctionSlot::Function)
            .chain(self.gaps.iter().map(FunctionSlot::Gap))
    }
}

/// Part of a logical channel, see `LogicalChannel::slots`
#[derive(Debug, Clone, Copy)]
pub enum FunctionSlot<'a> {
    Function(&'a ChannelFunction),
    Gap(&'a FunctionGap),
}

/// The values other DMX channels (by name) must have, in the resolution of these channels. Empty means always fulfilled.
pub type ModeConditions = BTreeMap<String, RangeInclusive<u32>>;

/// While all conditions are fulfilled, no function of the logical channel is active in this DMX range
#[derive(Debug, Clone, PartialEq)]
pub struct FunctionGap {
    /// In the resolution of the DMX channel
    pub dmx_range: RangeInclusive<u32>,
    pub conditions: ModeConditions,
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[verify(verify_self, push_to_roots)]
pub struct ChannelFunction {
    #[serde(rename = "@Name")]
    pub name: Name,
    // When this is None, it should count as NoFeature
    #[serde(rename = "@Attribute")]
    pub attribute: OptionalNodePath<Attribute>,
    #[serde(rename = "@OriginalAttribute", default,  deserialize_with = "empty_string_as_none")]
    pub original: Option<String>,
    #[serde(rename = "@DMXFrom", default = "default_channel_function_dmx_from")]
    pub dmx_from: DmxValue,
    /// Last DMX value of this function, in the resolution of the DMX channel. Not part of the XML, calculated by the
    /// verification from the DMXFrom of the next function.
    #[serde(skip)]
    pub dmx_to: InitAtVerification<DmxValue>,
    #[serde(rename = "@Default")]
    pub default: InitAtVerification<DmxValue>,
    #[serde(rename = "@PhysicalFrom", default = "default_channel_function_physical_from")]
    pub physical_from: Float,
    #[serde(rename = "@PhysicalTo", default = "default_channel_function_physical_to")]
    pub physical_to: Float,
    #[serde(rename = "@RealFade", default = "default_channel_function_real_fader")]
    pub real_fade: Float,
    #[serde(rename = "@RealAcceleration", default = "default_channel_function_real_acceleration")]
    pub real_acceleration: Float,
    #[serde(rename = "@Wheel", default)]
    pub wheel: OptionalNodePath<Wheel>,
    #[serde(rename = "@Emitter", default)]
    pub emitter: OptionalNodePath<Emitter>,
    #[serde(rename = "@Filter", default)]
    pub filter: OptionalNodePath<Filter>,
    #[serde(rename = "@ColorSpace", default)]
    pub color_space: OptionalNodePath<ColorSpace>,
    #[serde(rename = "@Gamut", default)]
    pub gamut: OptionalNodePath<Gamut>,

    #[serde(rename = "@ModeMaster", default)]
    pub mode_master: ModeMasterNodePath,
    #[serde(rename = "@ModeFrom", default)]
    pub mode_from: InitAtVerification<DmxValue>,
    #[serde(rename = "@ModeTo", default)]
    pub mode_to: InitAtVerification<DmxValue>,



    #[serde(rename = "@DMXProfile")]
    pub dmx_profile: OptionalNodePath<DmxProfile>,
    //The two following Attributes should be only used when dmx_profile is Some(..)
    #[serde(rename = "@Min", default)]
    pub dmx_profile_min: InitAtVerification<Float>,
    #[serde(rename = "@Max", default)]
    pub dmx_profile_max: InitAtVerification<Float>,

    #[serde(rename = "@CustomName", default)]
    pub custom_name: InitAtVerification<String>,

    #[serde(rename = "ChannelSet", default)]
    pub channel_sets: Vec<ChannelSet>,
    #[serde(rename = "SubChannelSet", default)]
    pub sub_channel_sets: Vec<SubChannelSet>
}


#[derive(Debug, Clone, Deserialize, GdtfVerify)]
pub struct ChannelSet {
    #[serde(rename = "@Name", default, deserialize_with = "empty_name_as_none")]
    pub name: Option<Name>,
    #[serde(rename = "@DMXFrom", default = "default_channel_set_from")]
    pub dmx_from: DmxValue,
    /// Last DMX value of this set, in the resolution of the DMX channel. Not part of the XML, calculated by the
    /// verification from the DMXFrom of the next set.
    #[serde(skip)]
    pub dmx_to: InitAtVerification<DmxValue>,
    #[serde(rename = "@PhysicalFrom", default)]
    pub physical_from: InitAtVerification<Float>,
    #[serde(rename = "@PhysicalTo", default)]
    pub physical_to: InitAtVerification<Float>,
    #[serde(rename = "@WheelSlotIndex", default)]
    pub wheel_slot_index: Option<Int>,
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
pub struct SubChannelSet {
    #[serde(rename = "@Name", default, deserialize_with = "empty_name_as_none")]
    pub name: Option<Name>,
    #[serde(rename = "@PhysicalFrom", default)]
    pub physical_from: Option<Float>,
    #[serde(rename = "@PhysicalTo", default)]
    pub physical_to: Option<Float>,
    #[serde(rename = "@SubPhysicalUnit")]
    pub sub_physical_unit: NodePath<SubPhysicalUnit>,
    #[serde(rename = "@DMXProfile", default)]
    pub dmx_profile: OptionalNodePath<DmxProfile>,
}


#[derive(Debug, Clone, Deserialize, GdtfVerify)]
#[verify(verify_self)]
pub struct DMXRelations {
    #[serde(rename = "Relation", default)]
    pub dmx_channels: Vec<DMXRelation>
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
pub struct DMXRelation {
    #[serde(rename = "@Name")]
    pub name: Name,
    #[serde(rename = "@Master")]
    pub master: NodePath<DMXChannel>,
    #[serde(rename = "@Follower")]
    pub follower: NodePath<ChannelFunction>,
    #[serde(rename = "@Type")]
    pub relation_type: DMXRelationType,
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
pub struct FTMacros {
    #[serde(rename = "FTMacro", default)]
    pub ft_macros: Vec<FTMacro>
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
pub struct FTMacro {
    #[serde(rename = "@Name")]
    pub name: Name,
    #[serde(rename = "@ChannelFunction", default)]
    pub channel_function: OptionalNodePath<ChannelFunction>,

    #[serde(rename = "MacroDMX", default)]
    pub macro_dmx: Option<FTMacroDMX>,
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
pub struct FTMacroDMX {
    #[serde(rename = "MacroDMXStep", default)]
    pub steps: Vec<FTMacroDMXStep>
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
pub struct FTMacroDMXStep {
    #[serde(rename = "@Duration", default = "default_ft_macro_step_duration")]
    pub duration: Float,
    #[serde(rename = "MacroDMXValue", default)]
    pub macro_dmx_value: Vec<FTMacroDMXValue>,
}

#[derive(Debug, Clone, Deserialize, GdtfVerify)]
pub struct FTMacroDMXValue {
    #[serde(rename = "@Value")]
    pub value: DmxValue,
    #[serde(rename = "@DMXChannel")]
    pub channel: NodePath<DMXChannel>,
}
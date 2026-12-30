use std::collections::HashSet;
use std::fmt;
use std::ops::RangeInclusive;
use crate::gdtf_xml_scheme::dmx_modes::{ChannelFunction, DMXChannel, DMXMode, FunctionGap, LogicalChannel, ModeConditions};
use crate::gdtf_xml_scheme::geometries::TopLevelGeometry;
use crate::parsing_helpers::{max_dmx_value, DMXAddress, DmxValue, DMXBreak};
use crate::parsing_helpers::defaults::{default_mode_master_from, default_mode_master_to};
use crate::parsing_helpers::verification::{InitAtVerification, VerifyWarning};
use crate::parsing_helpers::names_and_references::{ModeMasterNodePath, Named, NodePath, ReferencedGeometry, TopLevelGeometryNameReference};

impl DMXMode {
    pub(crate) fn verify_channel<'a>(
        channel: &'a DMXChannel, mode_geometry: &TopLevelGeometryNameReference, geometries: &Vec<TopLevelGeometry>,
        dmx_offsets: &mut HashSet<(u32, DMXAddress)>, non_native_channels: &mut Vec<&'a DMXChannel>
    ) -> Result<(), String> {

        if channel.geometry.is_part_of(mode_geometry, geometries)
            && let DMXBreak::Value(dmx_break) = channel.dmx_break
        {
            Self::insert_offsets(channel, dmx_break, dmx_offsets)?;
        } else {
            non_native_channels.push(channel);
        }

        Self::verify_logical_channels(channel)
    }

    fn insert_offsets(
        channel: &DMXChannel, dmx_break: u32, dmx_offsets: &mut HashSet<(u32, DMXAddress)>
    ) -> Result<(), String> {
        for offset in &channel.offset {
            if !dmx_offsets.insert((dmx_break, DMXAddress::from_u32(*offset))) {
                return Err(format!("DMX offset {} occurs more than once", offset))
            }
        }

        Ok(())
    }

    fn verify_logical_channels(channel: &DMXChannel) -> Result<(), String> {
        let mut logical_channels = HashSet::new();

        for logical_channel in &channel.logical_channels {
            if !logical_channels.insert(logical_channel.name()) {
                return Err(format!(
                    "Logical channel attribute '{}' is not unique for geometry '{}' within this DMX mode ",
                    logical_channel.name(), channel.name()
                ));
            }
        }

        Ok(())
    }

    pub(crate) fn verify_referenced_channels(
        channels: &[&DMXChannel], geometries: &[ReferencedGeometry],
        dmx_offsets: &mut HashSet<(u32, DMXAddress)>
    ) -> Result<(), String> {
        for geometry in geometries {
            for channel in channels.iter()
                .filter(|channel|
                    channel.geometry.eq(&geometry.geometry)
                )
            {
                for reference in geometry.dmx_break.iter()
                    .filter(|dmx_break|
                        dmx_break.dmx_break.as_dmx_break() == channel.dmx_break
                    )
                {

                    let dmx_break_value = reference.dmx_break.get_value();

                    for channel_offset in &channel.offset {
                        let offset = reference.dmx_offset + *channel_offset;
                        if !dmx_offsets.insert((dmx_break_value, offset)) {
                            return Err(format!("DMX offset {:?} occurs more than once", offset))
                        }
                    }
                }

            }
        }
        Ok(())
    }
}

/// The mode dependency of a channel function. All functions of a logical channel with the same dependency form a
/// "Mode Master Container", in which they split the DMX range of the channel between them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModeDependency {
    master: String,
    range: RangeInclusive<u32>,
}

impl ModeDependency {
    /// Checks that the ModeMaster function can even reach the values from ModeFrom to ModeTo.
    fn verify_inside_of(&self, master_range: &RangeInclusive<u32>, function: &ChannelFunction) -> Result<(), String> {
        if master_range.contains(self.range.start()) && master_range.contains(self.range.end()) {
            return Ok(());
        }

        Err(format!(
            "ChannelFunction '{}' is active from {} to {} of its ModeMaster '{}', but that function only ranges from {} \
             to {}", function.name, self.range.start(), self.range.end(), self.master, master_range.start(),
            master_range.end()
        ))
    }
}

/// If there is already a condition for the channel, both have to be fulfilled.
fn add_condition(conditions: &mut ModeConditions, channel_name: &str, range: RangeInclusive<u32>) {
    let range = match conditions.get(channel_name) {
        Some(existing) => intersect(existing, &range),
        None => range,
    };
    conditions.insert(channel_name.to_string(), range);
}

fn intersect(a: &RangeInclusive<u32>, b: &RangeInclusive<u32>) -> RangeInclusive<u32> {
    *a.start().max(b.start())..=*a.end().min(b.end())
}

/// Two conditions exclude each other if there is a channel on which no value fulfills both.
fn are_mutually_exclusive(a: &ModeConditions, b: &ModeConditions) -> bool {
    a.iter().any(|(channel, range)| {
        b.get(channel).is_some_and(|other| intersect(range, other).is_empty())
    })
}

/// False if the conditions contradict each other, which is possible with nested ModeMasters
fn can_be_fulfilled(conditions: &ModeConditions) -> bool {
    conditions.values().all(|range| !range.is_empty())
}

/// The parts of `outer` before and after `inner`
fn parts_outside(outer: &RangeInclusive<u32>, inner: &RangeInclusive<u32>) -> Vec<RangeInclusive<u32>> {
    let mut parts = Vec::new();
    if inner.start() > outer.start() {
        parts.push(*outer.start()..=inner.start() - 1);
    }
    if inner.end() < outer.end() {
        parts.push(inner.end() + 1..=*outer.end());
    }
    parts
}

impl fmt::Display for FunctionGap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.dmx_range.start(), self.dmx_range.end())?;
        for (i, (channel, range)) in self.conditions.iter().enumerate() {
            let separator = if i == 0 { " while" } else { " and" };
            write!(f, "{} '{}' is {}-{}", separator, channel, range.start(), range.end())?;
        }
        Ok(())
    }
}

/// A channel function with the values that are needed to calculate its DMX range
struct FunctionStart<'a> {
    function: &'a ChannelFunction,
    start: u32,
    dependency: Option<ModeDependency>,
}

/// A Mode Master Container, represented by its first function
struct ModeContainer<'a> {
    first_function: &'a ChannelFunction,
    dependency: Option<ModeDependency>,
    conditions: ModeConditions,
}

impl DMXChannel {
    /// Resolution of the channel in bytes. Virtual channels have no offsets and always use 4 bytes, like in the GDTF Builder.
    pub fn byte_count(&self) -> u8 {
        match self.offset.0.len() {
            0 => 4,
            offsets => offsets as u8,
        }
    }
}

impl ChannelFunction {
    fn remove_mode_master(&mut self) -> VerifyWarning {
        let master = std::mem::take(&mut self.mode_master);
        self.mode_from = InitAtVerification::Unused;
        self.mode_to = InitAtVerification::Unused;

        VerifyWarning::IgnoredExcessInformation(format!(
            "ModeMaster '{}' of ChannelFunction '{}' covers the whole range, so the function is always active. The \
             ModeMaster will be removed.", master.path_string(), self.name
        ))
    }

    /// The channel of the ModeMaster, even if the ModeMaster is a channel function
    fn master_channel<'a>(&self, mode: &'a DMXMode) -> Result<Option<&'a DMXChannel>, String> {
        match &self.mode_master {
            ModeMasterNodePath::ToDMXChannel(path) => mode.find_channel(&path.names[0]).map(Some),
            ModeMasterNodePath::ToChannelFunction(path) => mode.find_channel(&path.names[0]).map(Some),
            ModeMasterNodePath::Inactive => Ok(None),
        }
    }

    fn mode_dependency(&self, mode: &DMXMode) -> Result<Option<ModeDependency>, String> {
        let Some(master_channel) = self.master_channel(mode)? else {
            return Ok(None);
        };

        Ok(Some(ModeDependency {
            master: self.mode_master.path_string(),
            range: self.mode_range(master_channel.byte_count())?,
        }))
    }

    /// Sets ModeFrom and ModeTo to the used range, in the resolution of the ModeMaster channel. They are only used
    /// together with a ModeMaster.
    pub(crate) fn make_mode_range_verified(&mut self, mode: &DMXMode) -> Result<(), String> {
        let Some(master_channel) = self.master_channel(mode)? else {
            return Ok(());
        };

        let byte_count = master_channel.byte_count();
        let range = self.mode_range(byte_count)?;
        self.mode_from = InitAtVerification::Verified(DmxValue::Mirroring { value: *range.start(), byte_count });
        self.mode_to = InitAtVerification::Verified(DmxValue::Mirroring { value: *range.end(), byte_count });

        Ok(())
    }

    /// ModeFrom to ModeTo, in the resolution of the ModeMaster channel. If ModeTo has a lower resolution, it includes all
    /// values up to its next step.
    fn mode_range(&self, byte_count: u8) -> Result<RangeInclusive<u32>, String> {
        let from = self.mode_from.value().unwrap_or(&default_mode_master_from()).to_resolution(byte_count)
            .map_err(|e| format!("ChannelFunction '{}' has an invalid ModeFrom: {}", self.name, e))?;

        let to = self.mode_to.value().unwrap_or(&default_mode_master_to()).to_resolution_end(byte_count)
            .map_err(|e| format!("ChannelFunction '{}' has an invalid ModeTo: {}", self.name, e))?;

        if from > to {
            return Err(format!(
                "ChannelFunction '{}' defines a ModeFrom ({}) that is greater than its ModeTo ({})", self.name, from, to
            ));
        }

        Ok(from..=to)
    }
}

impl LogicalChannel {
    /// Calculates the DMX ranges of all channel functions, in the resolution of the DMX channel. A function ends where
    /// the next function of the same Mode Master Container starts, so the DMXFrom values in it have to be ascending.
    pub(crate) fn dmx_ranges(&self, byte_count: u8, mode: &DMXMode) -> Result<Vec<RangeInclusive<u32>>, String> {
        let functions = self.function_starts(byte_count, mode)?;

        functions.iter().enumerate()
            .map(|(i, current)| {
                let next = functions[i + 1..].iter().find(|other| other.dependency == current.dependency);
                let end = match next {
                    Some(next) => self.end_before(current, next)?,
                    None => max_dmx_value(byte_count),
                };
                Ok(current.start..=end)
            })
            .collect()
    }

    fn function_starts(&self, byte_count: u8, mode: &DMXMode) -> Result<Vec<FunctionStart<'_>>, String> {
        self.channel_functions.iter()
            .map(|function| {
                let start = function.dmx_from.to_resolution(byte_count)
                    .map_err(|e| format!("ChannelFunction '{}' has an invalid DMXFrom: {}", function.name, e))?;

                Ok(FunctionStart { function, start, dependency: function.mode_dependency(mode)? })
            })
            .collect()
    }

    /// Last DMX value of `current`, if `next` follows on it
    fn end_before(&self, current: &FunctionStart, next: &FunctionStart) -> Result<u32, String> {
        if next.start > current.start {
            return Ok(next.start - 1);
        }

        Err(format!(
            "ChannelFunctions '{}' and '{}' in LogicalChannel '{}' overlap: DMXFrom {} is followed by {}",
            current.function.name, next.function.name, self.name(), current.start, next.start
        ))
    }

    /// Checks that functions of different Mode Master Containers are never active at the same time.
    pub(crate) fn verify_mode_containers(&self, mode: &DMXMode) -> Result<(), String> {
        let containers = self.mode_containers(mode)?;

        for (i, container) in containers.iter().enumerate() {
            let overlapping = containers[..i].iter()
                .find(|other| !are_mutually_exclusive(&other.conditions, &container.conditions));

            if let Some(other) = overlapping {
                return Err(format!(
                    "ChannelFunctions '{}' and '{}' in LogicalChannel '{}' have different mode dependencies, but can \
                     be active at the same time", other.first_function.name, container.first_function.name, self.name()
                ));
            }
        }

        Ok(())
    }

    /// Everything in which no function is active. The functions must not overlap.
    pub(crate) fn find_gaps(&self, byte_count: u8, mode: &DMXMode) -> Result<Vec<FunctionGap>, String> {
        let mut containers = self.mode_containers(mode)?;
        containers.retain(|container| can_be_fulfilled(&container.conditions));

        let mut gaps = Self::gaps_before_first_functions(&containers, byte_count)?;
        gaps.extend(mode.conditions_without_container(&containers)?.into_iter()
            .map(|conditions| FunctionGap { dmx_range: 0..=max_dmx_value(byte_count), conditions })
        );

        Ok(gaps)
    }

    /// The first function of a container doesn't have to start at 0. The others always follow directly on each other.
    fn gaps_before_first_functions(containers: &[ModeContainer], byte_count: u8) -> Result<Vec<FunctionGap>, String> {
        let mut gaps = Vec::new();

        for container in containers {
            let start = container.first_function.dmx_from.to_resolution(byte_count)?;
            if start > 0 {
                gaps.push(FunctionGap { dmx_range: 0..=start - 1, conditions: container.conditions.clone() });
            }
        }

        Ok(gaps)
    }

    fn mode_containers(&self, mode: &DMXMode) -> Result<Vec<ModeContainer<'_>>, String> {
        let mut containers: Vec<ModeContainer> = Vec::new();

        for function in &self.channel_functions {
            let dependency = function.mode_dependency(mode)?;

            if !containers.iter().any(|container| container.dependency == dependency) {
                let conditions = mode.mode_conditions(function, &mut Vec::new())?;
                containers.push(ModeContainer { first_function: function, dependency, conditions });
            }
        }

        Ok(containers)
    }
}

impl DMXMode {
    /// Removes all ModeMasters that never restrict their function, because it is active for every value of the master.
    /// Without them, the function belongs to the same Mode Master Container as functions without a ModeMaster.
    pub(crate) fn remove_fulfilled_mode_masters(&mut self) -> Vec<VerifyWarning> {
        let are_fulfilled: Vec<bool> = self.dmx_channels.dmx_channels.iter()
            .flat_map(|channel| &channel.logical_channels)
            .flat_map(|logical_channel| &logical_channel.channel_functions)
            .map(|function| self.has_fulfilled_mode_master(function))
            .collect();

        self.dmx_channels.dmx_channels.iter_mut()
            .flat_map(|channel| &mut channel.logical_channels)
            .flat_map(|logical_channel| &mut logical_channel.channel_functions)
            .zip(are_fulfilled)
            .filter(|(_, is_fulfilled)| *is_fulfilled)
            .map(|(function, _)| function.remove_mode_master())
            .collect()
    }

    /// Invalid ModeMasters are not fulfilled, they cause an error later
    fn has_fulfilled_mode_master(&self, function: &ChannelFunction) -> bool {
        if matches!(function.mode_master, ModeMasterNodePath::Inactive) {
            return false;
        }

        self.mode_conditions(function, &mut Vec::new())
            .is_ok_and(|conditions| conditions.iter().all(|(name, range)| self.is_whole_range(name, range)))
    }

    fn is_whole_range(&self, channel_name: &str, range: &RangeInclusive<u32>) -> bool {
        self.find_channel(channel_name)
            .is_ok_and(|channel| *range == (0..=max_dmx_value(channel.byte_count())))
    }

    /// All conditions under which none of the containers is active. Starts with everything and removes one container
    /// after the other.
    fn conditions_without_container(&self, containers: &[ModeContainer]) -> Result<Vec<ModeConditions>, String> {
        let mut remaining = vec![ModeConditions::new()];

        for container in containers {
            let mut next = Vec::new();
            for conditions in remaining {
                next.extend(self.subtract_conditions(conditions, &container.conditions)?);
            }
            remaining = next;
        }

        Ok(remaining)
    }

    /// Splits `conditions` into parts and returns the ones that don't fulfill `removed`
    fn subtract_conditions(&self, mut conditions: ModeConditions, removed: &ModeConditions)
        -> Result<Vec<ModeConditions>, String>
    {
        if are_mutually_exclusive(&conditions, removed) {
            return Ok(vec![conditions]);
        }

        let mut parts = Vec::new();
        for (channel_name, removed_range) in removed {
            let range = match conditions.get(channel_name) {
                Some(range) => range.clone(),
                None => 0..=max_dmx_value(self.find_channel(channel_name)?.byte_count()),
            };

            for outside in parts_outside(&range, removed_range) {
                let mut part = conditions.clone();
                part.insert(channel_name.clone(), outside);
                parts.push(part);
            }
            conditions.insert(channel_name.clone(), intersect(&range, removed_range));
        }

        Ok(parts)
    }

    fn find_channel(&self, name: &str) -> Result<&DMXChannel, String> {
        self.dmx_channels.dmx_channels.iter()
            .find(|channel| channel.name() == name)
            .ok_or_else(|| format!("ModeMaster channel '{}' does not exist in DMX mode '{}'", name, self.name))
    }

    /// Finds a channel function and its DMX range
    fn find_function(&self, path: &NodePath<ChannelFunction>)
        -> Result<(&ChannelFunction, RangeInclusive<u32>), String>
    {
        let not_found = || format!("ModeMaster function '{}' does not exist in DMX mode '{}'", path, self.name);

        let [channel_name, logical_channel_name, function_name] = path.names.as_slice() else {
            return Err(not_found());
        };

        let channel = self.find_channel(channel_name)?;
        let logical_channel = channel.logical_channels.iter()
            .find(|logical_channel| logical_channel.name() == *logical_channel_name)
            .ok_or_else(not_found)?;
        let index = logical_channel.channel_functions.iter()
            .position(|function| function.name() == *function_name)
            .ok_or_else(not_found)?;

        let ranges = logical_channel.dmx_ranges(channel.byte_count(), self)?;

        Ok((&logical_channel.channel_functions[index], ranges[index].clone()))
    }

    /// Collects everything that has to be true for the function to be active. If the ModeMaster is a channel function,
    /// that one has to be active too, so its conditions are included. `visited` is used to detect circular ModeMasters.
    ///
    /// `function` must belong to this DMX mode. This is not checked: For a function of another mode, the ModeMaster would
    /// be looked up in the wrong mode and the result would be an error or wrong conditions.
    fn mode_conditions(&self, function: &ChannelFunction, visited: &mut Vec<String>) -> Result<ModeConditions, String> {
        let Some(dependency) = function.mode_dependency(self)? else {
            return Ok(ModeConditions::new());
        };

        let (channel_name, mut conditions) = match &function.mode_master {
            ModeMasterNodePath::Inactive => return Ok(ModeConditions::new()),
            ModeMasterNodePath::ToDMXChannel(path) => (&path.names[0], ModeConditions::new()),
            ModeMasterNodePath::ToChannelFunction(path) => {
                (&path.names[0], self.master_function_conditions(function, path, &dependency, visited)?)
            }
        };
        add_condition(&mut conditions, channel_name, dependency.range);

        Ok(conditions)
    }

    /// Collects the conditions under which the ModeMaster function of `function` is active.
    fn master_function_conditions(
        &self, function: &ChannelFunction, master_path: &NodePath<ChannelFunction>, dependency: &ModeDependency,
        visited: &mut Vec<String>
    ) -> Result<ModeConditions, String> {
        if visited.contains(&dependency.master) {
            return Err(format!("Circular ModeMaster detected: '{}'", dependency.master));
        }
        visited.push(dependency.master.clone());

        let (master, master_range) = self.find_function(master_path)?;
        dependency.verify_inside_of(&master_range, function)?;

        self.mode_conditions(master, visited)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::parsing_helpers::names_and_references::ModeMasterObject;
    use std::io::Cursor;
    use bytes::Bytes;
    use zip::{ZipArchive, ZipWriter};
    use crate::gdtf_xml_scheme::{FixtureType, Gdtf};
    use crate::gdtf_xml_scheme::dmx_modes::{DMXChannels, FunctionSlot};
    use crate::gdtf_xml_scheme::supported_protocols::RDMSoftwareVersionID;
    use crate::parsing_helpers::verification::{VerificationRoots, Verify, VerifySelf};

    fn verify(channels: &str) -> Result<DMXMode, String> {
        verify_with_warnings(channels).map(|(mode, _)| mode)
    }

    fn verify_with_warnings(channels: &str) -> Result<(DMXMode, Vec<String>), String> {
        let mode = format!(r#"<DMXMode Name="Mode" Geometry="Base"><DMXChannels>{channels}</DMXChannels></DMXMode>"#);
        let (mut fixture_type, warnings) = verify_gdtf(r#"<Geometry Name="Base"/>"#, &mode)?;
        Ok((fixture_type.dmx_modes.modes.remove(0), warnings))
    }

    /// Runs the whole verification on a minimal GDTF with the given geometries and DMX modes
    pub(crate) fn verify_gdtf(geometries: &str, modes: &str) -> Result<(FixtureType, Vec<String>), String> {
        let xml = format!(r#"
            <GDTF DataVersion="1.2">
                <FixtureType Name="Test" Manufacturer="Test" FixtureTypeID="id">
                    <AttributeDefinitions>
                        <FeatureGroups><FeatureGroup Name="G" Pretty="G"><Feature Name="F"/></FeatureGroup></FeatureGroups>
                        <Attributes>
                            <Attribute Name="A" Pretty="A" Feature="G.F">
                                <SubPhysicalUnit Type="Duration" PhysicalFrom="0" PhysicalTo="1"/>
                            </Attribute>
                            <Attribute Name="B" Pretty="B" Feature="G.F"/>
                            <Attribute Name="C" Pretty="C" Feature="G.F"/>
                        </Attributes>
                    </AttributeDefinitions>
                    <Geometries>{geometries}</Geometries>
                    <DMXModes>{modes}</DMXModes>
                </FixtureType>
            </GDTF>"#);
        let mut gdtf = Gdtf::from_xml(&xml).unwrap();

        let zip = ZipWriter::new(Cursor::new(Vec::new())).finish().unwrap().into_inner();
        let mut archive = ZipArchive::new(Cursor::new(Bytes::from(zip))).unwrap();

        let warnings = gdtf.verify(&mut VerificationRoots::new(), &mut archive)?;
        Ok((gdtf.fixture_type, warnings.iter().map(|w| w.to_string()).collect()))
    }

    fn channel(attribute: &str, offset: &str, functions: &str) -> String {
        format!(
            r#"<DMXChannel Offset="{offset}" Geometry="Base">
                <LogicalChannel Attribute="{attribute}">{functions}</LogicalChannel>
            </DMXChannel>"#
        )
    }

    fn function(name: &str, from: &str) -> String {
        format!(r#"<ChannelFunction Name="{name}" DMXFrom="{from}"/>"#)
    }

    fn dependent(name: &str, from: &str, master: &str, mode_from: &str, mode_to: &str) -> String {
        format!(
            r#"<ChannelFunction Name="{name}" DMXFrom="{from}" ModeMaster="{master}" ModeFrom="{mode_from}"
                ModeTo="{mode_to}"/>"#
        )
    }

    fn dmx_to(mode: &DMXMode, channel: usize) -> Vec<u32> {
        mode.dmx_channels.dmx_channels[channel].logical_channels.iter()
            .flat_map(|logical_channel| logical_channel.channel_functions.iter())
            .map(|function| match &function.dmx_to {
                InitAtVerification::Verified(DmxValue::Mirroring { value, .. }) => *value,
                other => panic!("dmx_to is not verified: {:?}", other),
            })
            .collect()
    }

    fn assert_err(result: Result<DMXMode, String>, expected: &str) {
        let error = result.err().expect("Expected an error");
        assert!(error.contains(expected), "Unexpected error: {}", error);
    }

    #[test]
    fn ascending_functions_get_dmx_to() {
        let functions = function("1", "0/1") + &function("2", "140/1");

        assert_eq!(dmx_to(&verify(&channel("A", "1", &functions)).unwrap(), 0), [139, 255]);
        assert_eq!(dmx_to(&verify(&channel("A", "1,2", &functions)).unwrap(), 0), [35979, 65535]);
    }

    #[test]
    fn virtual_channel_has_4_bytes() {
        let functions = function("1", "0/1") + &function("2", "128/1");
        assert_eq!(dmx_to(&verify(&channel("A", "None", &functions)).unwrap(), 0), [0x8080807F, u32::MAX]);
    }

    #[test]
    fn same_or_descending_start_overlaps() {
        assert_err(verify(&channel("A", "1", &(function("1", "0/1") + &function("2", "0/1")))), "overlap");
        assert_err(verify(&channel("A", "1", &(function("1", "9/1") + &function("2", "5/1")))), "overlap");
        // Same value in different resolutions
        assert_err(verify(&channel("A", "1,2", &(function("1", "128/1") + &function("2", "32896/2")))), "overlap");
    }

    #[test]
    fn invalid_dmx_from_is_rejected() {
        assert_err(verify(&channel("A", "1", &function("1", "300/1"))), "invalid DMXFrom");
    }

    #[test]
    fn logical_channels_are_independent() {
        // Split channel: Every logical channel covers the whole range
        let xml = format!(
            r#"<DMXChannel Offset="1" Geometry="Base">
                <LogicalChannel Attribute="A">{}</LogicalChannel>
                <LogicalChannel Attribute="B">{}</LogicalChannel>
            </DMXChannel>"#,
            function("Dimmer", "0/1") + &function("NoFeature 1", "140/1"),
            function("NoFeature 2", "0/1") + &function("Strobe", "140/1"),
        );
        assert_eq!(dmx_to(&verify(&xml).unwrap(), 0), [139, 255, 139, 255]);
    }

    #[test]
    fn containers_split_the_range_separately() {
        let functions = dependent("1", "0/1", "Base_A", "0/1", "34/1")
            + &dependent("2", "100/1", "Base_A", "0/1", "34/1")
            + &dependent("3", "0/1", "Base_A", "35/1", "255/1");
        let xml = channel("A", "1", &function("M", "0/1")) + &channel("B", "2", &functions);
        assert_eq!(dmx_to(&verify(&xml).unwrap(), 1), [99, 255, 255]);
    }

    #[test]
    fn overlapping_containers_are_rejected() {
        let master = channel("A", "1", &function("M", "0/1"));

        let overlapping = dependent("1", "0/1", "Base_A", "0/1", "35/1") + &dependent("2", "0/1", "Base_A", "35/1", "255/1");
        assert_err(verify(&(master.clone() + &channel("B", "2", &overlapping))), "active at the same time");

        let without_master = function("1", "0/1") + &dependent("2", "128/1", "Base_A", "35/1", "255/1");
        assert_err(verify(&(master + &channel("B", "2", &without_master))), "active at the same time");
    }

    #[test]
    fn different_masters_are_not_exclusive() {
        let functions = dependent("1", "0/1", "Base_A", "0/1", "10/1") + &dependent("2", "0/1", "Base_B", "11/1", "20/1");
        let xml = channel("A", "1", &function("M", "0/1"))
            + &channel("B", "2", &function("M", "0/1"))
            + &channel("C", "3", &functions);
        assert_err(verify(&xml), "active at the same time");
    }

    #[test]
    fn mode_range_must_be_ascending_and_inside_of_master_function() {
        let master = channel("A", "1,2", &(function("M1", "0/1") + &function("M2", "140/1")));
        let check = |path: &str, from: &str, to: &str| {
            verify(&(master.clone() + &channel("B", "3", &dependent("1", "0/1", path, from, to))))
        };

        assert!(check("Base_A.A.M1", "0/1", "139/1").is_ok());
        assert!(check("Base_A.A.M2", "140/1", "255/1").is_ok());
        assert_err(check("Base_A.A.M1", "0/1", "140/1"), "only ranges from 0 to 35979");
        assert_err(check("Base_A.A.M2", "139/1", "255/1"), "only ranges from 35980 to 65535");
        assert_err(check("Base_A", "20/1", "10/1"), "greater than its ModeTo");
    }

    #[test]
    fn mode_to_includes_all_values_before_the_next_step() {
        let master = channel("A", "1,2", &function("M", "0/1"));
        let functions = |second_from: &str| dependent("1", "0/1", "Base_A", "0/1", "139/1")
            + &dependent("2", "0/1", "Base_A", second_from, "255/1");
        let verify_functions = |second_from: &str| verify(&(master.clone() + &channel("B", "3", &functions(second_from))));

        let mode = verify_functions("140/1").unwrap();
        let functions = &mode.dmx_channels.dmx_channels[1].logical_channels[0].channel_functions;
        assert_eq!(*verified(&functions[0].mode_from), "0/2".parse().unwrap());
        assert_eq!(*verified(&functions[0].mode_to), "35979/2".parse().unwrap());
        assert_eq!(*verified(&functions[1].mode_from), "35980/2".parse().unwrap());
        assert_eq!(*verified(&functions[1].mode_to), "65535/2".parse().unwrap());

        assert_err(verify_functions("35979/2"), "active at the same time");
    }

    /// Gaps of the first logical channel in the last DMX channel, and the warnings about gaps
    fn find_gaps(channels: &str) -> (Vec<String>, Vec<String>) {
        let (mut mode, mut warnings) = verify_with_warnings(channels).unwrap();
        warnings.retain(|warning| warning.contains("no active function"));

        let channel = mode.dmx_channels.dmx_channels.pop().unwrap();
        let gaps = channel.logical_channels[0].slots()
            .filter_map(|slot| match slot {
                FunctionSlot::Gap(gap) => Some(gap.to_string()),
                FunctionSlot::Function(_) => None,
            })
            .collect();
        (gaps, warnings)
    }

    #[test]
    fn complete_channels_have_no_gaps() {
        let master = channel("A", "1,2", &function("M", "0/1"));
        let functions = dependent("1", "0/1", "Base_A", "0/1", "139/1") + &dependent("2", "0/1", "Base_A", "140/1", "255/1");

        assert_eq!(find_gaps(&master), (vec![], vec![]));
        assert_eq!(find_gaps(&(master + &channel("B", "3", &functions))), (vec![], vec![]));
    }

    #[test]
    fn gap_before_the_first_function_is_found() {
        let (gaps, warnings) = find_gaps(&channel("A", "1", &(function("1", "129/1") + &function("2", "200/1"))));
        assert_eq!(gaps, ["0-128"]);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("0-128"), "{}", warnings[0]);

        let functions = dependent("1", "10/1", "Base_A", "0/1", "99/1") + &dependent("2", "0/1", "Base_A", "100/1", "255/1");
        let (gaps, _) = find_gaps(&(channel("A", "1", &function("M", "0/1")) + &channel("B", "2", &functions)));
        assert_eq!(gaps, ["0-9 while 'Base_A' is 0-99"]);
    }

    #[test]
    fn gaps_between_mode_ranges_are_found() {
        let functions = dependent("1", "0/1", "Base_A", "32/1", "99/1") + &dependent("2", "0/1", "Base_A", "110/1", "127/1");
        let (gaps, warnings) = find_gaps(&(channel("A", "1", &function("M", "0/1")) + &channel("B", "2,3", &functions)));

        assert_eq!(gaps, [
            "0-65535 while 'Base_A' is 0-31", "0-65535 while 'Base_A' is 100-109", "0-65535 while 'Base_A' is 128-255",
        ]);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn inactive_master_function_causes_a_gap() {
        // B1 and B2 both cover the whole range of B, but are active at different values of A
        let masters = channel("A", "1", &function("M", "0/1")) + &channel("B", "2", &(
            dependent("B1", "0/1", "Base_A", "0/1", "99/1") + &dependent("B2", "0/1", "Base_A", "100/1", "255/1")
        ));
        let c1 = dependent("C1", "0/1", "Base_B.B.B1", "0/1", "255/1");
        let c2 = dependent("C2", "0/1", "Base_B.B.B2", "0/1", "255/1");
        let gaps_of_c = |functions: &str| find_gaps(&(masters.clone() + &channel("C", "3", functions))).0;

        assert!(find_gaps(&masters).0.is_empty());
        assert_eq!(gaps_of_c(&c1), ["0-255 while 'Base_A' is 100-255"]);
        assert!(gaps_of_c(&(c1.clone() + &c2)).is_empty());
    }

    #[test]
    fn gaps_can_depend_on_multiple_channels() {
        let xml = channel("A", "1", &function("M", "0/1"))
            + &channel("B", "2", &(
                dependent("B1", "0/1", "Base_A", "0/1", "99/1") + &dependent("B2", "0/1", "Base_A", "100/1", "255/1")
            ))
            + &channel("C", "3", &dependent("C1", "0/1", "Base_B.B.B1", "0/1", "49/1"));

        assert_eq!(find_gaps(&xml).0, [
            "0-255 while 'Base_A' is 100-255", "0-255 while 'Base_A' is 0-99 and 'Base_B' is 50-255",
        ]);
    }

    #[test]
    fn mode_masters_with_whole_range_are_removed() {
        let master = channel("A", "1,2", &(function("M", "0/1")));
        let is_removed = |functions: &str, path: &str, to: &str| {
            let follower = dependent("1", "0/1", path, "0/1", to) + &function("2", "80/1");
            let mode = verify(&(master.clone() + functions + &channel("C", "4", &follower)))?;
            let first = &mode.dmx_channels.dmx_channels.last().unwrap().logical_channels[0].channel_functions[0];
            Ok::<_, String>(matches!(first.mode_master, ModeMasterNodePath::Inactive))
        };

        // The functions share the range like functions without a ModeMaster
        assert_eq!(is_removed("", "Base_A", "255/1"), Ok(true));
        assert_eq!(is_removed("", "Base_A.A.M", "255/1"), Ok(true));
        assert!(is_removed("", "Base_A", "254/1").unwrap_err().contains("active at the same time"));

        // B1 covers the whole range of B, but isn't always active
        let b = channel("B", "3", &(
            dependent("B1", "0/1", "Base_A", "0/1", "99/1") + &dependent("B2", "0/1", "Base_A", "100/1", "255/1")
        ));
        assert_eq!(is_removed(&b, "Base_B", "255/1"), Ok(true));
        assert!(is_removed(&b, "Base_B.B.B1", "255/1").unwrap_err().contains("active at the same time"));
    }

    #[test]
    fn cascaded_masters_are_followed() {
        // C depends on functions of B, which depend on different values of A. The ranges on B are the same.
        let a = channel("A", "1", &function("M", "0/1"));
        let b = channel("B", "2", &(
            dependent("B1", "0/1", "Base_A", "0/1", "99/1") + &dependent("B2", "0/1", "Base_A", "100/1", "255/1")
        ));
        let c = |second_master: &str| channel("C", "3", &(
            dependent("C1", "0/1", "Base_B.B.B1", "0/1", "255/1") + &dependent("C2", "0/1", second_master, "0/1", "255/1")
        ));

        assert!(verify(&(a.clone() + &b + &c("Base_B.B.B2"))).is_ok());
        assert_err(verify(&(a + &b + &c("Base_B"))), "active at the same time");
    }

    #[test]
    fn circular_masters_are_rejected() {
        let xml = channel("A", "1", &dependent("1", "0/1", "Base_B.B.1", "0/1", "255/1"))
            + &channel("B", "2", &dependent("1", "0/1", "Base_A.A.1", "0/1", "255/1"));
        assert_err(verify(&xml), "Circular ModeMaster");
    }

    /// Verifies a 1 byte channel, in which a function with the given attributes and sets goes from 10 to 99
    fn verify_function(attributes: &str, sets: &str) -> (ChannelFunction, Vec<String>) {
        let functions = format!(
            r#"<ChannelFunction Name="1" DMXFrom="0/1" Default="0/1"/>
            <ChannelFunction Name="2" DMXFrom="10/1" {attributes}>{sets}</ChannelFunction>
            <ChannelFunction Name="3" DMXFrom="100/1" Default="100/1"/>"#
        );
        let (mut mode, warnings) = verify_with_warnings(&channel("A", "1", &functions)).unwrap();
        let function = mode.dmx_channels.dmx_channels[0].logical_channels[0].channel_functions.remove(1);
        (function, warnings)
    }

    fn verified<T: std::fmt::Debug>(value: &InitAtVerification<T>) -> &T {
        match value {
            InitAtVerification::Verified(value) => value,
            other => panic!("Value is not verified: {:?}", other),
        }
    }

    #[test]
    fn same_offset_on_top_level_geometry_is_rejected() {
        let xml = channel("A", "1,2", &function("1", "0/1")) + &channel("B", "2", &function("1", "0/1"));
        assert_err(verify(&xml), "DMX offset 2 occurs more than once");
    }

    #[test]
    fn mode_master_needs_a_valid_path() {
        let parse = |master: &str| quick_xml::de::from_str::<DMXChannel>(
            &channel("A", "1", &dependent("1", "0/1", master, "0/1", "0/1"))
        );
        let is_inactive = |channel: DMXChannel| {
            matches!(channel.logical_channels[0].channel_functions[0].mode_master, ModeMasterNodePath::Inactive)
        };

        assert!(is_inactive(parse("").unwrap()));
        assert!(!is_inactive(parse("Base_A").unwrap()));
        assert!(!is_inactive(parse("Base_A.A.1").unwrap()));
        for master in ["Base_A.A", "Base_A.A.1.2"] {
            assert!(parse(master).unwrap_err().to_string().contains("Invalid ModeMaster"));
        }
    }

    #[test]
    fn relations_with_unknown_paths_are_removed() {
        let relation = |name: &str, master: &str, follower: &str| format!(
            r#"<Relation Name="{name}" Master="{master}" Follower="{follower}" Type="Multiply"/>"#
        );
        let mode = format!(
            r#"<DMXMode Name="Mode" Geometry="Base"><DMXChannels>{}</DMXChannels><Relations>{}</Relations></DMXMode>"#,
            channel("A", "1", r#"<ChannelFunction Name="1" Default="0/1"/>"#),
            relation("Valid", "Base_A", "Base_A.A.1") + &relation("Master", "Base_X", "Base_A.A.1")
                + &relation("Follower", "Base_A", "Base_A.A.2"),
        );
        let (fixture_type, warnings) = verify_gdtf(r#"<Geometry Name="Base"/>"#, &mode).unwrap();

        let relations = &fixture_type.dmx_modes.modes[0].relations.as_ref().unwrap().dmx_channels;
        assert_eq!(relations.iter().map(|relation| relation.name.as_str()).collect::<Vec<_>>(), ["Valid"]);
        assert_eq!(warnings.len(), 2, "{:?}", warnings);
    }

    #[test]
    fn sub_channel_sets_with_unknown_unit_are_removed() {
        let functions = r#"<ChannelFunction Name="1" Attribute="A" Default="0/1">
            <SubChannelSet Name="Valid" SubPhysicalUnit="Duration"/><SubChannelSet Name="Wrong" SubPhysicalUnit="Value"/>
        </ChannelFunction>"#;
        let (mode, warnings) = verify_with_warnings(&channel("A", "1", functions)).unwrap();

        let sets = &mode.dmx_channels.dmx_channels[0].logical_channels[0].channel_functions[0].sub_channel_sets;
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].name.as_ref().unwrap().as_str(), "Valid");
        assert_eq!(warnings.len(), 1, "{:?}", warnings);
    }

    #[test]
    fn rdm_personalities_with_unknown_mode_are_removed() {
        let (fixture_type, _) = verify_gdtf(
            r#"<Geometry Name="Base"/>"#, r#"<DMXMode Name="Mode" Geometry="Base"><DMXChannels/></DMXMode>"#
        ).unwrap();
        let mut roots = VerificationRoots::new();
        roots.push(Box::new(fixture_type));

        let mut version: RDMSoftwareVersionID = quick_xml::de::from_str(
            r#"<SoftwareVersionID Value="1"><DMXPersonality Value="1" DMXMode="Mode"/><DMXPersonality Value="2" DMXMode="X"/>
            </SoftwareVersionID>"#
        ).unwrap();

        assert_eq!(version.verify_self(&mut roots).unwrap().len(), 1);
        assert_eq!(version.dmx_personality.len(), 1);
    }

    #[test]
    fn names_keep_spaces_at_the_end() {
        let mode = r#"<DMXMode Name="Mode" Geometry="Head "><DMXChannels>
            <DMXChannel Offset="1" Geometry="Head " InitialFunction="Head _A.A.2">
                <LogicalChannel Attribute="A">
                    <ChannelFunction Name="1" DMXFrom="0/1" Default="0/1"/>
                    <ChannelFunction Name="2" DMXFrom="10/1" Default="10/1"/>
                </LogicalChannel>
            </DMXChannel>
        </DMXChannels></DMXMode>"#;
        let (fixture_type, warnings) = verify_gdtf(r#"<Geometry Name="Head "/>"#, mode).unwrap();

        let channel = &fixture_type.dmx_modes.modes[0].dmx_channels.dmx_channels[0];
        assert_eq!(verified(&channel.initial_function).to_string(), "Head _A.A.2");
        assert!(warnings.is_empty(), "{:?}", warnings);
    }

    #[test]
    fn multiple_revisions_nodes_are_merged() {
        let revisions = |text: &str| format!(
            r#"<Revisions><Revision Text="{text}" Date="2020-01-13T02:09:38"/></Revisions>"#
        );
        let xml = format!(
            r#"<FixtureType Name="T" Manufacturer="T" FixtureTypeID="id">
                <AttributeDefinitions><FeatureGroups/><Attributes/></AttributeDefinitions>
                {}<Geometries/><DMXModes/><Revisions/>{}
            </FixtureType>"#, revisions("1"), revisions("2")
        );
        let fixture_type: FixtureType = quick_xml::de::from_str(&xml).unwrap();

        let mut revisions = fixture_type.revisions.unwrap();
        let warnings = revisions.verify_self(&mut VerificationRoots::new()).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].to_string().contains("There are 3 Revisions nodes"));

        let texts: Vec<_> = revisions.revisions.into_iter().map(|revision| revision.text).collect();
        assert_eq!(texts, ["1", "2"]);
    }

    #[test]
    fn unknown_fields_cause_warnings() {
        let geometries = r#"<Geometry Name="Base" Unknown="1"><Axis Name="Axis" Other="2"/></Geometry>"#;
        let mode = r#"<DMXMode Name="Mode" Geometry="Base"><DMXChannels/><Something><Nested/></Something></DMXMode>"#;
        let (_, warnings) = verify_gdtf(geometries, mode).unwrap();

        assert_eq!(warnings.len(), 3, "{:?}", warnings);
        for field in ["@Unknown", "@Other", "Something"] {
            assert!(warnings.iter().any(|warning| warning.contains(field)), "{} is missing in {:?}", field, warnings);
        }
    }

    #[test]
    fn unknown_geometries_are_skipped_with_warning() {
        let geometries = r#"<Foo Name="Foo"><Axis Name="Lost"/></Foo>
            <Geometry Name="Base"><Axis Name="Axis"><Bar/><Beam Name="Beam" Model=""/></Axis><Bar/></Geometry>"#;
        let mode = r#"<DMXMode Name="Mode" Geometry="Base"><DMXChannels/></DMXMode>"#;
        let (fixture_type, warnings) = verify_gdtf(geometries, mode).unwrap();

        let geometries = &fixture_type.geometries.geometries;
        assert_eq!(geometries.len(), 1);
        let content = format!("{:?}", geometries);
        assert!(content.contains("Beam"));
        assert!(!content.contains("Lost") && !content.contains("Unknown"));

        let skipped: Vec<_> = warnings.iter().filter(|warning| warning.contains("unknown type")).collect();
        assert_eq!(skipped.len(), 3, "{:?}", warnings);
        for (warning, place) in skipped.iter().zip(["1 in 'Geometries'", "2 in 'Base'", "1 in 'Axis'"]) {
            assert!(warning.contains(place), "{} is missing in {}", place, warning);
        }
    }

    #[test]
    fn links_to_skipped_geometries_are_rejected() {
        let verify_links = |mode_geometry: &str, channel_geometry: &str, reference: &str| {
            let geometries = format!(
                r#"<Foo Name="Foo"/><Geometry Name="Base"><Bar Name="Bar"><Axis Name="Child"/></Bar>
                    <GeometryReference Name="Reference" Geometry="{reference}"/></Geometry><Geometry Name="Other"/>"#
            );
            let mode = format!(
                r#"<DMXMode Name="Mode" Geometry="{mode_geometry}"><DMXChannels>
                    <DMXChannel Offset="1" Geometry="{channel_geometry}">
                        <LogicalChannel Attribute="A"><ChannelFunction Name="1" Default="0/1"/></LogicalChannel>
                    </DMXChannel>
                </DMXChannels></DMXMode>"#
            );
            verify_gdtf(&geometries, &mode).map(|_| ())
        };

        assert_eq!(verify_links("Base", "Base", "Other"), Ok(()));
        for (mode, channel, reference, missing) in [
            ("Foo", "Base", "Other", "Foo"),
            ("Base", "Bar", "Other", "Bar"),
            ("Base", "Child", "Other", "Child"),
            ("Base", "Base", "Foo", "Foo"),
        ] {
            let error = verify_links(mode, channel, reference).unwrap_err();
            assert!(error.contains(&format!("{missing} not found")), "Unexpected error: {}", error);
        }
    }

    #[test]
    fn missing_mode_geometry_uses_the_only_geometry() {
        let mode = r#"<DMXMode Name="Mode"><DMXChannels/></DMXMode>"#;

        let (fixture_type, warnings) = verify_gdtf(r#"<Geometry Name="Base"/>"#, mode).unwrap();
        assert_eq!(fixture_type.dmx_modes.modes[0].geometry.as_str(), "Base");
        assert_eq!(warnings.len(), 1, "{:?}", warnings);

        let error = verify_gdtf(r#"<Geometry Name="Base"/><Geometry Name="Other"/>"#, mode).err().unwrap();
        assert!(error.contains("has no Geometry"), "Unexpected error: {}", error);
    }

    #[test]
    fn channel_default_is_passed_on_to_function() {
        let verify_channel = |attributes: &str| {
            let xml = format!(
                r#"<DMXChannel Offset="1,2" Geometry="Base" Default="32768/2" {attributes}>
                    <LogicalChannel Attribute="A">{}</LogicalChannel>
                </DMXChannel>"#, function("1", "0/1") + &function("2", "100/1") + &function("3", "200/1")
            );
            let (mut mode, warnings) = verify_with_warnings(&xml).unwrap();
            (mode.dmx_channels.dmx_channels.remove(0), warnings)
        };

        let (channel, warnings) = verify_channel("");
        assert_eq!(verified(&channel.initial_function).to_string(), "Base_A.A.2");
        let functions = &channel.logical_channels[0].channel_functions;
        assert_eq!(*verified(&functions[0].default), "0/1".parse().unwrap());
        assert_eq!(*verified(&functions[1].default), "32768/2".parse().unwrap());
        let count = |text: &str| warnings.iter().filter(|warning| warning.contains(text)).count();
        assert_eq!(warnings.len(), 3, "{:?}", warnings);
        assert_eq!(count("DMXChannel 'Base_A' has a Default"), 1);
        assert_eq!(count("In GDTF 1.0 this is normal"), 2); // The other functions still have no default

        let (channel, _) = verify_channel(r#"InitialFunction="Base_A.A.3""#);
        assert_eq!(verified(&channel.initial_function).to_string(), "Base_A.A.3");
    }

    #[test]
    fn unknown_mode_geometry_is_rejected() {
        let mode = r#"<DMXMode Name="Mode" Geometry="Missing"><DMXChannels/></DMXMode>"#;
        let error = verify_gdtf(r#"<Geometry Name="Base"/>"#, mode).err().unwrap();
        assert!(error.contains("Top-Level-Geometry Missing not found"), "Unexpected error: {}", error);
    }

    #[test]
    fn more_than_4_offsets_are_rejected() {
        let parse = |offset: &str| quick_xml::de::from_str::<DMXChannel>(&channel("A", offset, ""));

        assert!(parse("1,2,3,4").is_ok());
        assert!(parse("1,2,3,4,5").unwrap_err().to_string().contains("at most 4 offsets"));
    }

    #[test]
    fn names_have_to_be_unique() {
        let same_functions = function("1", "0/1") + &function("1", "10/1");
        assert_err(verify(&channel("A", "1", &same_functions)), "ChannelFunction name '1' is not unique");

        let same_channels = channel("A", "1", &function("1", "0/1")) + &channel("A", "2", &function("1", "0/1"));
        assert_err(verify(&same_channels), "DMXChannel name 'Base_A' is not unique");
    }

    #[test]
    fn channels_without_function_can_have_the_same_name() {
        for attribute in ["NoFeature", "Dummy"] {
            let mode = format!(
                r#"<DMXMode Name="Mode" Geometry="Base"><DMXChannels>{}</DMXChannels></DMXMode>"#,
                (1..=3).map(|offset| channel(attribute, &offset.to_string(), "")).collect::<String>()
            );
            let mut channels: DMXMode = quick_xml::de::from_str(&mode).unwrap();
            let warnings = channels.dmx_channels.verify_self(&mut VerificationRoots::new()).unwrap();
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].to_string().contains(&format!("'Base_{attribute}' is not unique")));
        }
    }

    #[test]
    fn mode_master_on_shared_channel_name_is_rejected() {
        let placeholders = |count: u32| (1..=count)
            .map(|offset| channel("NoFeature", &offset.to_string(), &function("1", "0/1")))
            .collect::<String>();
        let verify_channels = |count: u32, master: &str| {
            let follower = channel("A", "9", &dependent("1", "0/1", master, "0/1", "255/1"));
            let xml = format!("<DMXChannels>{}{}</DMXChannels>", placeholders(count), follower);
            let mut channels: DMXChannels = quick_xml::de::from_str(&xml).unwrap();
            channels.verify_self(&mut VerificationRoots::new()).map(|warnings| warnings.len())
        };

        for master in ["Base_NoFeature", "Base_NoFeature.NoFeature.1"] {
            assert_eq!(verify_channels(1, master), Ok(0));
            assert!(verify_channels(2, master).unwrap_err().contains("is ambiguous"));
        }
        assert_eq!(verify_channels(2, ""), Ok(1));
    }

    #[test]
    fn channels_without_logical_channel_are_kept() {
        let empty = |offset: u8| format!(r#"<DMXChannel Offset="{offset}" Geometry="Base"/>"#);
        let (mode, warnings) = verify_with_warnings(&(empty(1) + &empty(2))).unwrap();

        assert_eq!(mode.dmx_channels.dmx_channels.len(), 2);
        assert_eq!(warnings.iter().filter(|warning| warning.contains("has no LogicalChannel")).count(), 2);
        assert_err(verify(&(empty(1) + &empty(1))), "occurs more than once");
    }

    /// Verifies two channels, the first one with the given attributes. Returns its InitialFunction.
    fn verify_initial_function(attributes: &str) -> (String, Vec<String>) {
        let xml = format!(
            r#"<DMXChannel Offset="1" Geometry="Base" {attributes}>
                <LogicalChannel Attribute="A">
                    <ChannelFunction Name="1" DMXFrom="0/1" Default="0/1"/>
                    <ChannelFunction Name="2" DMXFrom="10/1" Default="10/1"/>
                </LogicalChannel>
                <LogicalChannel Attribute="B"><ChannelFunction Name="3" DMXFrom="0/1" Default="0/1"/></LogicalChannel>
            </DMXChannel>
            <DMXChannel Offset="2" Geometry="Base">
                <LogicalChannel Attribute="C"><ChannelFunction Name="4" DMXFrom="0/1" Default="0/1"/></LogicalChannel>
            </DMXChannel>"#
        );
        let (mode, warnings) = verify_with_warnings(&xml).unwrap();
        (verified(&mode.dmx_channels.dmx_channels[0].initial_function).to_string(), warnings)
    }

    #[test]
    fn valid_initial_function_is_kept() {
        for path in ["Base_A.A.1", "Base_A.A.2", "Base_A.B.3"] {
            let (initial, warnings) = verify_initial_function(&format!(r#"InitialFunction="{path}""#));
            assert_eq!(initial, path);
            assert!(warnings.is_empty(), "{:?}", warnings);
        }
    }

    #[test]
    fn missing_initial_function_uses_default() {
        let (initial, warnings) = verify_initial_function("");
        assert_eq!(initial, "Base_A.A.1");
        assert!(warnings.is_empty(), "{:?}", warnings);
    }

    #[test]
    fn invalid_initial_function_uses_default_with_warning() {
        // Wrong format, unknown function, function of another logical channel, function of another DMX channel
        for path in ["", "Base_A", "Base_A.A.9", "Base_A.A.3", "Base_C.C.4"] {
            let (initial, warnings) = verify_initial_function(&format!(r#"InitialFunction="{path}""#));
            assert_eq!(initial, "Base_A.A.1");
            assert_eq!(warnings.len(), 1, "{:?}", warnings);
        }
    }

    #[test]
    fn verified_paths_can_be_resolved() {
        // Both modes have the same names, so the paths have to find the nodes of their own mode
        let mode = |name: &str, default: &str| format!(
            r#"<DMXMode Name="{name}" Geometry="Base"><DMXChannels>{}
                <DMXChannel Offset="2" Geometry="Base"><LogicalChannel Attribute="B">
                    <ChannelFunction Name="1" Attribute="A" ModeMaster="Base_A" ModeFrom="0/1" ModeTo="9/1">
                        <SubChannelSet Name="S" PhysicalFrom="0" PhysicalTo="1" SubPhysicalUnit="Duration"/>
                    </ChannelFunction>
                    <ChannelFunction Name="2" ModeMaster="Base_A.A.1" ModeFrom="10/1" ModeTo="255/1"/>
                </LogicalChannel></DMXChannel>
            </DMXChannels></DMXMode>"#,
            channel("A", "1", &format!(r#"<ChannelFunction Name="1" Default="{default}"/>"#))
        );
        let modes = mode("M1", "1/1") + &mode("M2", "2/1");
        let (fixture_type, _) = verify_gdtf(r#"<Geometry Name="Base"/>"#, &modes).unwrap();

        for name in ["M1", "M2"] {
            let [master, dependent] = fixture_type.mode(name).unwrap().dmx_channels.dmx_channels.as_slice() else {
                panic!("Mode {} should have 2 channels", name);
            };
            let master_function = &master.logical_channels[0].channel_functions[0];
            let functions = &dependent.logical_channels[0].channel_functions;

            assert!(verified(&master.initial_function).resolve(&fixture_type)
                .is_some_and(|function| std::ptr::eq(function, master_function)));
            assert!(matches!(functions[0].mode_master.resolve(&fixture_type),
                Some(ModeMasterObject::DMXChannel(found)) if std::ptr::eq(found, master)));
            assert!(matches!(functions[1].mode_master.resolve(&fixture_type),
                Some(ModeMasterObject::ChannelFunction(found)) if std::ptr::eq(found, master_function)));
            assert!(master_function.mode_master.resolve(&fixture_type).is_none());
            assert_eq!(functions[0].attribute.resolve(&fixture_type).unwrap().name.as_str(), "A");
            assert!(functions[0].sub_channel_sets[0].sub_physical_unit.resolve(&fixture_type).is_some());
            assert!(functions[0].wheel.resolve(&fixture_type).is_none());
        }
        assert!(fixture_type.mode("M3").is_none());
    }

    #[test]
    fn channel_without_functions_has_no_initial_function() {
        let mode = verify(&channel("A", "1", "")).unwrap();
        assert!(matches!(mode.dmx_channels.dmx_channels[0].initial_function, InitAtVerification::Unused));
    }

    #[test]
    fn physical_values_have_defaults() {
        let (function, _) = verify_function("", "");
        assert_eq!((function.physical_from, function.physical_to), (0.0, 1.0));
    }

    #[test]
    fn default_has_to_be_in_range_of_function() {
        for default in ["10/1", "99/1"] {
            let (function, warnings) = verify_function(&format!(r#"Default="{default}""#), "");
            assert_eq!(*verified(&function.default), default.parse().unwrap());
            assert!(warnings.is_empty(), "{:?}", warnings);
        }

        for attributes in [r#"Default="9/1""#, r#"Default="100/1""#, r#"Default="300/1""#, ""] {
            let (function, warnings) = verify_function(attributes, "");
            assert_eq!(*verified(&function.default), "10/1".parse().unwrap());
            assert_eq!(warnings.len(), 1, "{:?}", warnings);
        }
    }

    #[test]
    fn channel_sets_get_dmx_to_and_inherit_physical_values() {
        let (function, warnings) = verify_function(
            r#"Default="10/1" PhysicalFrom="5" PhysicalTo="7""#,
            r#"<ChannelSet Name="A" DMXFrom="10/1"/><ChannelSet Name="B" DMXFrom="50/1" PhysicalFrom="6" PhysicalTo="6"/>"#
        );
        assert!(warnings.is_empty(), "{:?}", warnings);

        let sets: Vec<_> = function.channel_sets.iter()
            .map(|set| (verified(&set.dmx_to).clone(), *verified(&set.physical_from), *verified(&set.physical_to)))
            .collect();
        assert_eq!(sets, [("49/1".parse().unwrap(), 5.0, 7.0), ("99/1".parse().unwrap(), 6.0, 6.0)]);
    }

    #[test]
    fn invalid_channel_sets_are_removed() {
        let (function, warnings) = verify_function(
            r#"Default="10/1""#,
            r#"<ChannelSet Name="Before" DMXFrom="9/1"/>
            <ChannelSet Name="A" DMXFrom="10/1"/>
            <ChannelSet Name="Same" DMXFrom="10/1"/>
            <ChannelSet Name="TooBig" DMXFrom="300/1"/>
            <ChannelSet Name="B" DMXFrom="50/1"/>
            <ChannelSet Name="Descending" DMXFrom="40/1"/>
            <ChannelSet Name="After" DMXFrom="100/1"/>"#
        );

        let sets: Vec<_> = function.channel_sets.iter()
            .map(|set| (set.name.as_ref().unwrap().as_str(), verified(&set.dmx_to).clone()))
            .collect();
        assert_eq!(sets, [("A", "49/1".parse().unwrap()), ("B", "99/1".parse().unwrap())]);
        assert_eq!(warnings.len(), 5, "{:?}", warnings);
    }
}

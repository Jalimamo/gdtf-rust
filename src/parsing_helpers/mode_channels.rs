use std::collections::HashSet;
use crate::gdtf_xml_scheme::FixtureType;
use crate::gdtf_xml_scheme::dmx_modes::{DMXChannel, DMXMode};
use crate::gdtf_xml_scheme::geometries::{GeometryItem, GeometryReference, GeometryReferenceDmxBreak, TopLevelGeometry};
use crate::parsing_helpers::{DMXBreak, DMXAddress};
use crate::parsing_helpers::names_and_references::{combine_breaks, GeometryNameReference};
use crate::parsing_helpers::verification::VerifyWarning;
use crate::parsing_helpers::verification::VerifyWarning::{FallbackUsed, InvalidInformationDiscarded, ProcessingSkipped};

/// A channel the fixture really has. A `DMXChannel` exists only once in the file, but if its geometry is used multiple
/// times by GeometryReferences, it has one instance for each of them. For example the red channel of every pixel.
#[derive(Debug, Clone)]
pub struct ChannelInstance<'a> {
    pub channel: &'a DMXChannel,
    /// All geometries from the top level geometry of the mode to the geometry of the channel, including the
    /// GeometryReferences between them. The names in the path and the name of the channel identify the instance.
    pub path: Vec<&'a GeometryItem>,
    /// Not relevant for virtual channels
    pub dmx_break: u32,
    /// From coarse to fine and relative to the start address of the DMX break, so 1 is the start address itself.
    /// Empty for virtual channels.
    pub addresses: Vec<u32>,
}

impl FixtureType {
    /// All channels the fixture really has in this mode, see [`ChannelInstance`]. The mode has to be part of the fixture
    /// type.
    pub fn channels<'a>(&'a self, mode: &'a DMXMode) -> Vec<ChannelInstance<'a>> {
        // The verification ensures that the geometry of the mode exists
        ModeChannels::find(mode, &self.geometries.geometries).map_or(Vec::new(), |channels| channels.instances)
    }
}

/// A place in the geometry tree of a mode. Referenced geometries have one for every reference.
struct GeometryUsage<'a> {
    path: Vec<&'a GeometryItem>,
    /// The combined breaks of all GeometryReferences in the path. None, if there are no references.
    breaks: Option<Vec<GeometryReferenceDmxBreak>>,
}

impl GeometryUsage<'_> {
    fn is_usage_of(&self, geometry: &GeometryNameReference) -> bool {
        self.path.last().is_some_and(|item| item.name() == geometry.as_str())
    }

    /// DMX break and address of the reference. None, if the channel needs a break that isn't defined.
    fn start_of(&self, channel: &DMXChannel) -> Option<(u32, DMXAddress)> {
        let Some(breaks) = &self.breaks else {
            return channel.dmx_break.get_value().map(|dmx_break| (dmx_break, DMXAddress::from_u32(1)));
        };

        // References are marked with Overwrite for all modes, even if only one mode needs it
        breaks.iter().find(|reference| reference.dmx_break.as_dmx_break() == channel.dmx_break)
            .or_else(|| breaks.iter().find(|reference| {
                channel.dmx_break == DMXBreak::Value(reference.dmx_break.get_value())
            }))
            .map(|reference| (reference.dmx_break.get_value(), reference.dmx_offset))
    }
}

/// Finds all usages of all geometries of a mode
#[derive(Default)]
struct GeometryWalker<'a> {
    top_levels: &'a [TopLevelGeometry],
    path: Vec<&'a GeometryItem>,
    usages: Vec<GeometryUsage<'a>>,
    warnings: Vec<VerifyWarning>,
}

impl<'a> GeometryWalker<'a> {
    fn visit(&mut self, item: &'a GeometryItem, breaks: Option<&[GeometryReferenceDmxBreak]>) {
        self.path.push(item);

        if let GeometryItem::GeometryReference(reference) = item {
            self.visit_reference(reference, breaks);
        } else {
            self.usages.push(GeometryUsage { path: self.path.clone(), breaks: breaks.map(<[_]>::to_vec) });
            for child in GeometryNameReference::children(item) {
                self.visit(child, breaks);
            }
        }

        self.path.pop();
    }

    fn visit_reference(&mut self, reference: &'a GeometryReference, breaks: Option<&[GeometryReferenceDmxBreak]>) {
        if self.path.iter().any(|item| item.name() == reference.geometry.as_str()) {
            self.warnings.push(ProcessingSkipped(format!(
                "Circular GeometryReference detected: '{}'.", reference.geometry
            )));
            return;
        }

        let combined_breaks = combine_breaks(breaks, &reference.dmx_break, &mut self.warnings);

        if let Some(referenced) = reference.geometry.get_this_geometry(self.top_levels) {
            self.visit(&referenced.geometry, Some(&combined_breaks));
        }
    }
}

/// All channel instances of a mode
#[derive(Default)]
pub(crate) struct ModeChannels<'a> {
    pub(crate) instances: Vec<ChannelInstance<'a>>,
    pub(crate) warnings: Vec<VerifyWarning>,
    /// DMX break and address
    used_addresses: HashSet<(u32, u32)>,
}

impl<'a> ModeChannels<'a> {
    pub(crate) fn find(mode: &'a DMXMode, top_levels: &'a [TopLevelGeometry]) -> Result<Self, String> {
        let Some(top_level) = mode.geometry.get_this_geometry(top_levels) else {
            return Err(format!("Top-Level-Geometry {} not found", mode.geometry));
        };

        let mut walker = GeometryWalker { top_levels, ..Default::default() };
        walker.visit(&top_level.geometry, None);

        let mut result = Self { warnings: walker.warnings, ..Default::default() };
        let mut unplaced = Vec::new();

        for channel in &mode.dmx_channels.dmx_channels {
            let usages: Vec<_> = walker.usages.iter().filter(|usage| usage.is_usage_of(&channel.geometry)).collect();
            if usages.is_empty() {
                unplaced.push((channel, vec![&top_level.geometry]));
            }

            for usage in usages {
                match usage.start_of(channel).or_else(|| channel.default_start_if_virtual()) {
                    Some(start) => result.add_instance(channel, usage.path.clone(), start)?,
                    None if usage.breaks.is_none() => unplaced.push((channel, usage.path.clone())),
                    None => result.warnings.push(missing_break_warning(channel, &usage.path)),
                }
            }
        }

        // Has to happen at the end, because only then all used addresses are known
        for (channel, path) in unplaced {
            result.add_unplaced_channel(channel, path);
        }

        Ok(result)
    }

    fn add_instance(
        &mut self, channel: &'a DMXChannel, path: Vec<&'a GeometryItem>, (dmx_break, start): (u32, DMXAddress)
    ) -> Result<(), String> {
        let addresses: Vec<u32> = channel.offset.0.iter().map(|offset| (start + *offset).as_absolute()).collect();

        for address in &addresses {
            if !self.used_addresses.insert((dmx_break, *address)) {
                return Err(format!("DMX offset {} occurs more than once", address));
            }
        }

        self.instances.push(ChannelInstance { channel, path, dmx_break, addresses });
        Ok(())
    }

    /// The geometry of the channel is not part of the mode, or it needs a GeometryReference and there is none. If the
    /// addresses are free, the channel most likely exists anyway.
    fn add_unplaced_channel(&mut self, channel: &'a DMXChannel, path: Vec<&'a GeometryItem>) {
        let problem = format!(
            "The geometry of DMXChannel '{}' is not part of the DMXMode, or its DMXBreak needs a GeometryReference",
            channel.name()
        );
        let place = path_string(&path);
        let start = channel.default_start();
        let is_free = channel.offset.0.iter().all(|offset| !self.used_addresses.contains(&(start.0, *offset)));

        let warning = if !channel.is_virtual() && is_free && self.add_instance(channel, path, start).is_ok() {
            FallbackUsed(format!("{}. It will be used as a channel of '{}' in DMXBreak {}.", problem, place, start.0))
        } else {
            InvalidInformationDiscarded(format!(
                "{}. It will be ignored, because it is virtual or its DMX address is already used.", problem
            ))
        };
        self.warnings.push(warning);
    }
}

fn missing_break_warning(channel: &DMXChannel, path: &[&GeometryItem]) -> VerifyWarning {
    InvalidInformationDiscarded(format!(
        "DMXChannel '{}' has no DMX address in '{}', because the GeometryReference has no matching Break. It will be \
         ignored there.", channel.name(), path_string(path)
    ))
}

impl DMXChannel {
    fn is_virtual(&self) -> bool {
        self.offset.0.is_empty()
    }

    /// DMX break and address for channels that are not part of a GeometryReference
    fn default_start(&self) -> (u32, DMXAddress) {
        (self.dmx_break.get_value().unwrap_or(1), DMXAddress::from_u32(1))
    }

    /// Virtual channels have no address, so they don't need a matching break
    fn default_start_if_virtual(&self) -> Option<(u32, DMXAddress)> {
        self.is_virtual().then(|| self.default_start())
    }
}

fn path_string(path: &[&GeometryItem]) -> String {
    path.iter().map(|item| item.name()).collect::<Vec<_>>().join(".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsing_helpers::dmx_verification::tests::verify_gdtf;

    fn channel(geometry: &str, attribute: &str, dmx_break: &str, offset: &str) -> String {
        format!(
            r#"<DMXChannel Geometry="{geometry}" DMXBreak="{dmx_break}" Offset="{offset}">
                <LogicalChannel Attribute="{attribute}"><ChannelFunction Name="1" Default="0/1"/></LogicalChannel>
            </DMXChannel>"#
        )
    }

    /// All instances as "path attribute break: addresses", and all warnings
    fn find(geometries: &str, channels: &str) -> Result<(Vec<String>, Vec<String>), String> {
        let mode = format!(r#"<DMXMode Name="Mode" Geometry="Base"><DMXChannels>{channels}</DMXChannels></DMXMode>"#);
        let (fixture_type, warnings) = verify_gdtf(geometries, &mode)?;

        let instances = fixture_type.channels(fixture_type.mode("Mode").unwrap()).iter()
            .map(|instance| format!(
                "{} {} {}: {:?}", path_string(&instance.path), instance.channel.logical_channels[0].attribute,
                instance.dmx_break, instance.addresses
            ))
            .collect();
        Ok((instances, warnings))
    }

    #[test]
    fn referenced_channels_have_one_instance_per_reference() {
        let geometries = r#"
            <Geometry Name="Base">
                <GeometryReference Name="Pixel 1" Geometry="Pixel"><Break DMXOffset="3" DMXBreak="1"/></GeometryReference>
                <GeometryReference Name="Pixel 2" Geometry="Pixel"><Break DMXOffset="6" DMXBreak="1"/></GeometryReference>
            </Geometry>
            <Geometry Name="Pixel"><Geometry Name="Led"/></Geometry>"#;
        let channels = channel("Base", "A", "1", "1,2") + &channel("Led", "B", "1", "2,3") + &channel("Pixel", "C", "1", "");

        let (instances, warnings) = find(geometries, &channels).unwrap();
        assert_eq!(instances, [
            "Base A 1: [1, 2]",
            "Base.Pixel 1.Pixel.Led B 1: [4, 5]", "Base.Pixel 2.Pixel.Led B 1: [7, 8]",
            "Base.Pixel 1.Pixel C 1: []", "Base.Pixel 2.Pixel C 1: []",
        ]);
        assert!(warnings.is_empty(), "{:?}", warnings);

        let error = find(geometries, &(channels + &channel("Base", "B", "1", "8"))).unwrap_err();
        assert!(error.contains("DMX offset 8 occurs more than once"), "{}", error);
    }

    #[test]
    fn offsets_of_nested_references_are_added() {
        let (instances, _) = find(
            r#"<Geometry Name="Base">
                <GeometryReference Name="Bar 2" Geometry="Bar"><Break DMXOffset="11" DMXBreak="1"/></GeometryReference>
            </Geometry>
            <Geometry Name="Bar">
                <GeometryReference Name="Pixel 2" Geometry="Pixel"><Break DMXOffset="4" DMXBreak="1"/></GeometryReference>
            </Geometry>
            <Geometry Name="Pixel"/>"#,
            &channel("Pixel", "A", "1", "1"),
        ).unwrap();
        assert_eq!(instances, ["Base.Bar 2.Bar.Pixel 2.Pixel A 1: [14]"]);
    }

    #[test]
    fn overwrite_uses_the_last_break() {
        let (instances, _) = find(
            r#"<Geometry Name="Base"><GeometryReference Name="Pixel 1" Geometry="Pixel">
                <Break DMXOffset="5" DMXBreak="1"/><Break DMXOffset="7" DMXBreak="2"/>
            </GeometryReference></Geometry><Geometry Name="Pixel"/>"#,
            &(channel("Pixel", "A", "1", "1") + &channel("Pixel", "B", "Overwrite", "1")),
        ).unwrap();
        assert_eq!(instances, ["Base.Pixel 1.Pixel A 1: [5]", "Base.Pixel 1.Pixel B 2: [7]"]);
    }

    #[test]
    fn missing_break_causes_a_warning() {
        let (instances, warnings) = find(
            r#"<Geometry Name="Base"><GeometryReference Name="Pixel 1" Geometry="Pixel">
                <Break DMXOffset="5" DMXBreak="1"/>
            </GeometryReference></Geometry><Geometry Name="Pixel"/>"#,
            &channel("Pixel", "A", "2", "1"),
        ).unwrap();
        assert!(instances.is_empty(), "{:?}", instances);
        assert!(warnings.len() == 1 && warnings[0].contains("no matching Break"), "{:?}", warnings);
    }

    #[test]
    fn unplaced_channels_are_used_if_their_address_is_free() {
        let geometries = r#"<Geometry Name="Base"><Geometry Name="Head"/></Geometry><Geometry Name="Other"/>"#;

        for (unplaced, expected) in [
            (channel("Other", "B", "1", "2"), Some("Base B 1: [2]")),
            (channel("Head", "B", "Overwrite", "2"), Some("Base.Head B 1: [2]")),
            (channel("Other", "B", "1", "1"), None),
            (channel("Other", "B", "1", ""), None),
        ] {
            // The address of a later channel is also used
            let (instances, warnings) = find(geometries, &(unplaced + &channel("Base", "A", "1", "1"))).unwrap();
            assert_eq!(instances[0], "Base A 1: [1]");
            assert_eq!(instances.get(1).map(String::as_str), expected);
            assert_eq!(warnings.len(), 1, "{:?}", warnings);
        }
    }
}

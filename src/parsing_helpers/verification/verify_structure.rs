use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::RangeInclusive;
use crate::gdtf_xml_scheme::{
    FixtureType, Gdtf,
    attribute_definitions::{Attribute, Attributes},
    dmx_modes::{
        ChannelFunction, ChannelSet, DMXChannel, DMXChannels, DMXMode, DMXModes, DMXRelations, LogicalChannel
    },
    geometries::{
        BeamGeometry, Geometries, GeometryItem, GeometryReference, InventoryGeometry, LaserGeometry, PinPatchNode,
        StructureGeometry, SupportGeometry, WiringObjectGeometry
    },
    models::Models,
    physical_descriptions::{
        Emitter, Filter, Measurement, PhysicalDescriptions
    },
    revisions::Revisions,
    supported_protocols::RDMSoftwareVersionID,
    wheels::{
        PrismFacet, WheelSlot
    }
};
use crate::gdtf_xml_scheme::geometries::TopLevelGeometry;
use crate::parsing_helpers::{
    BeamType, ColorCie, DMXBreak, DmxValue, Float, LaserColorType, StructureCrossSectionType, SupportType,
    WiringObjectComponentType,
    defaults::{
        default_beam_angle, default_color_cie, default_field_angle,
        default_rectangle_ratio, default_throw_ratio
    },
    mode_channels::ModeChannels,
    names_and_references::{
        GeometryNameReference, Name, NodePath, TopLevelGeometryNameReference, Named
    },
    verification::{
        InitAtVerification, VerificationRoots, VerifySelf, VerifyWarning, InitAtVerification::{Unused, Unverified, Verified},
        VerifyWarning::{
            ConstraintIgnored, FallbackUsed, IgnoredExcessInformation, InvalidInformationDiscarded, ValueCorrected
        }
    },
};

impl VerifySelf for Gdtf {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings: Vec<_> = self.unknown_fields.iter()
            .map(|field| IgnoredExcessInformation(format!("Unknown field '{}' will be ignored", field)))
            .collect();

        if self.has_wrong_checksum {
            warnings.push(ConstraintIgnored(
                "The description.xml has a wrong checksum in the GDTF archive. It will be used anyway.".into()
            ));
        }

        Ok(warnings)
    }
}

impl VerifySelf for Revisions {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings: Vec<VerifyWarning> = self.discarded.iter()
            .map(|problem| InvalidInformationDiscarded(format!("{}. The revision will be removed.", problem)))
            .collect();

        if self.merged_nodes > 0 {
            warnings.push(ValueCorrected(format!(
                "There are {} Revisions nodes, but only one is allowed. They were merged.", self.merged_nodes + 1
            )));
        }

        Ok(warnings)
    }
}

impl VerifySelf for FixtureType {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        self.set_missing_mode_geometries()
    }
}

impl FixtureType {
    /// If there is only one top level geometry, it has to be the geometry of all modes
    fn set_missing_mode_geometries(&mut self) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings = Vec::new();

        for mode in self.dmx_modes.modes.iter_mut().filter(|mode| mode.geometry.as_str().is_empty()) {
            let [only_geometry] = self.geometries.geometries.as_slice() else {
                return Err(format!(
                    "DMXMode '{}' has no Geometry, and it is unclear which top level geometry should be used", mode.name
                ));
            };

            mode.geometry = TopLevelGeometryNameReference(GeometryNameReference::from_geometry_item(&only_geometry.geometry).0);
            warnings.push(FallbackUsed(format!(
                "DMXMode '{}' has no Geometry. '{}' will be used, because it is the only top level geometry.",
                mode.name, mode.geometry
            )));
        }

        Ok(warnings)
    }
}

impl VerifySelf for Models {
    /// References always find the first model with a name, so renaming the others doesn't change what they refer to
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut used_names: HashSet<String> = self.models.iter().map(|model| model.name()).collect();
        let mut seen = HashSet::new();
        let mut warnings = Vec::new();

        for model in &mut self.models {
            if seen.insert(model.name()) {
                continue;
            }

            let new_name = free_name(&model.name, &used_names);
            warnings.push(ValueCorrected(format!(
                "Model name '{}' is not unique. The later model will be renamed to '{}'.", model.name, new_name
            )));
            used_names.insert(new_name.to_string());
            model.name = new_name;
        }

        Ok(warnings)
    }
}

/// Appends the first number from 2 on that results in an unused name
fn free_name(name: &Name, used_names: &HashSet<String>) -> Name {
    (2..)
        .map(|number| format!("{} {}", name, number))
        .find(|candidate| !used_names.contains(candidate))
        .and_then(|candidate| Name::new(&candidate).ok())
        .expect("A valid name with a number is still valid")
}

impl VerifySelf for Attributes {
    /// References always find the first attribute with a name, so the others were never used
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut first_attributes = HashMap::new();
        let mut warnings = Vec::new();

        self.attributes.retain(|attribute| {
            // The debug text contains all fields, so it is the same for identical attributes
            let content = format!("{:?}", attribute);
            let Some(first_content) = first_attributes.get(&attribute.name) else {
                first_attributes.insert(attribute.name.clone(), content);
                return true;
            };

            let difference = if *first_content == content { "identical" } else { "DIFFERENT" };
            warnings.push(InvalidInformationDiscarded(format!(
                "Attribute name '{}' is not unique. The later, {} attribute will be removed.", attribute.name, difference
            )));
            false
        });

        Ok(warnings)
    }
}

impl VerifySelf for Attribute {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings = Vec::new();
        warnings.extend(self.remove_invalid_color());

        if self.feature.0.is_none() {
            warnings.push(ConstraintIgnored(format!("Attribute '{}' has no Feature, but it is required.", self.name)));
        }

        Ok(warnings)
    }
}

impl Attribute {
    /// The color of an attribute is optional and only used for display, so an invalid one is not worth an error
    fn remove_invalid_color(&mut self) -> Option<VerifyWarning> {
        let problem = self.color.as_ref()?.find_problem()?;
        self.color = None;

        Some(InvalidInformationDiscarded(format!(
            "Attribute '{}' has an invalid Color, which will be removed. {}", self.name, problem
        )))
    }
}

impl VerifySelf for Emitter {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings: Vec<VerifyWarning> = Vec::new();
        warnings.extend(self.remove_invalid_color());

        if self.color.is_none() && self.dominant_wave_length.is_none() {
            return Err(format!(
                "Emitter '{}' is missing required 'DominantWaveLength' because 'Color' is omitted.",
                self.name
            ));
        }

        self.measurements.retain(|measurement| Self::verify_measurement(&self.name, measurement, &mut warnings));

        Ok(warnings)
    }
}

impl Emitter {
    /// Without a DominantWaveLength the color is required, so an invalid one is kept and causes an error later
    fn remove_invalid_color(&mut self) -> Option<VerifyWarning> {
        self.dominant_wave_length?;
        let problem = self.color.as_ref()?.find_problem()?;
        self.color = None;

        Some(FallbackUsed(format!(
            "Emitter '{}' has an invalid Color. Its DominantWaveLength will be used instead. {}", self.name, problem
        )))
    }

    /// Returns false, if the measurement can't be used
    fn verify_measurement(emitter_name: &Name, measurement: &Measurement, warnings: &mut Vec<VerifyWarning>) -> bool {
        if measurement.luminous_intensity.is_none() {
            warnings.push(InvalidInformationDiscarded(format!(
                "Emitter {} has a measurement without luminous intensity", emitter_name
            )));

            return false;
        }

        if measurement.physical_unit.0.eq(&0.0) {
            warnings.push(InvalidInformationDiscarded(format!(
                "Emitter '{}' defines a measurement at physical percentage 0. This is redundant and contradicts \
                 DIN SPEC 15800, but processing will continue.", emitter_name
            )));
            return false;
        }

        if measurement.transmission.is_some() {
            warnings.push(IgnoredExcessInformation(format!(
                "Emitter {} has a measurement with transmission, which will be ignored", emitter_name
            )))
        }

        true
    }
}

impl VerifySelf for WheelSlot {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let warning = replace_invalid_color(&mut self.color, &format!("Wheel slot '{}'", self.name));
        Ok(warning.into_iter().collect())
    }
}

impl VerifySelf for PrismFacet {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        Ok(replace_invalid_color(&mut self.color, "Prism facet").into_iter().collect())
    }
}

/// Uses white, the default of the spec, if the color is invalid
fn replace_invalid_color(color: &mut ColorCie, owner: &str) -> Option<VerifyWarning> {
    let problem = color.find_problem()?;
    *color = default_color_cie();

    Some(FallbackUsed(format!("{} has an invalid Color, white will be used instead. {}", owner, problem)))
}

impl VerifySelf for Filter {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings = Vec::new();

        self.measurements.retain(|measurement| {
            if measurement.transmission.is_none() {
                warnings.push(InvalidInformationDiscarded(format!(
                    "Filter {} has a measurement without transmission", self.name
                )));
                return false;
            }

            if measurement.luminous_intensity.is_some() {
                warnings.push(IgnoredExcessInformation(format!(
                    "Filter {} has a measurement with luminous intensity, which will be ignored", self.name
                )));
            }

            true
        });

        Ok(warnings)
    }
}

impl VerifySelf for PhysicalDescriptions {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut seen_names = HashSet::new();
        let mut warnings = Vec::new();

        if let Some(main_color_space) = &self.color_space {
            seen_names.insert(main_color_space.name.as_str());
        }

        if let Some(additional) = &self.additional_color_spaces {
            for cs in &additional.color_spaces {
                if seen_names.insert(cs.name.as_str()) {
                    continue;
                }

                if cs.name.as_str().is_empty() {
                    warnings.push(ConstraintIgnored("There is more than one ColorSpace without a name.".into()));
                } else {
                    return Err(format!(
                        "Duplicate ColorSpace name '{}' detected. Names must be unique across the default ColorSpace \
                         and AdditionalColorSpaces.", cs.name
                    ));
                }
            }
        }

        Ok(warnings)
    }
}

impl VerifySelf for BeamGeometry {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        Ok(match self.beam_type {
            BeamType::Wash | BeamType::Spot | BeamType::PC | BeamType::Fresnel | BeamType::Glow =>
                self.verify_round_beam(),
            BeamType::Rectangle => self.verify_rectangle_beam(),
            BeamType::None => self.discard_beam_properties(),
        })
    }
}

impl BeamGeometry {
    fn verify_round_beam(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();
        warnings.extend(self.verify_beam_angles());

        if self.throw_ratio.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Beam '{}' defines a ThrowRatio, which is only valid for BeamType 'Rectangle'. The value will \
                 be ignored and removed.", self.name
            )));
        }

        if self.rectangle_ratio.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Beam '{}' defines a RectangleRatio, which is only valid for BeamType 'Rectangle'. The value \
                 will be ignored and removed.", self.name
            )));
        }

        warnings
    }

    /// Uses the defaults for both angles, if the BeamAngle is greater than the FieldAngle
    fn verify_beam_angles(&mut self) -> Option<VerifyWarning> {
        let beam_angle = *self.beam_angle.verify_or_default(default_beam_angle());
        let field_angle = *self.field_angle.verify_or_default(default_field_angle());

        if beam_angle <= field_angle {
            return None;
        }

        self.beam_angle = Verified(default_beam_angle());
        self.field_angle = Verified(default_field_angle());

        Some(FallbackUsed(format!(
            "Beam '{}' defines a BeamAngle ({}) that is greater than its FieldAngle ({}). This is physically invalid, \
             the defaults will be used instead.", self.name, beam_angle, field_angle
        )))
    }

    fn verify_rectangle_beam(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        self.throw_ratio.verify_or_default(default_throw_ratio());
        self.rectangle_ratio.verify_or_default(default_rectangle_ratio());

        if self.beam_angle.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Beam '{}' of type 'Rectangle' defines a BeamAngle. This property is ignored for rectangular \
                 beams.", self.name
            )));
        }

        if self.field_angle.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Beam '{}' of type 'Rectangle' defines a FieldAngle. This property is ignored for rectangular \
                 beams.", self.name
            )));
        }

        warnings
    }

    fn discard_beam_properties(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        if self.beam_angle.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Beam '{}' of type 'None' defines a BeamAngle, which will be ignored.", self.name
            )));
        }
        if self.field_angle.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Beam '{}' of type 'None' defines a FieldAngle, which will be ignored.", self.name
            )));
        }
        if self.throw_ratio.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Beam '{}' of type 'None' defines a ThrowRatio, which will be ignored.", self.name
            )));
        }
        if self.rectangle_ratio.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Beam '{}' of type 'None' defines a RectangleRatio, which will be ignored.", self.name
            )));
        }

        warnings
    }
}

impl VerifySelf for Geometries {
    fn verify_self(&mut self, roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        collect_geometry_names_from_top_level(self.geometries.iter())?;

        if let Some(fixture_type) = roots.get_mut_from_type::<FixtureType>() {
            let refs_to_overwrite = self.find_refs_to_overwrite(&fixture_type.dmx_modes.modes);

            apply_overwrites_to_geometries(&mut self.geometries, &refs_to_overwrite);
            set_top_level_types(&mut self.geometries, &fixture_type.dmx_modes.modes);
        }

        Ok(self.unknown_geometries.iter()
            .map(|geometry| InvalidInformationDiscarded(format!(
                "Geometry {} has an unknown type and will be skipped, including its children", geometry
            )))
            .collect())
    }
}

impl Geometries {
    /// Names of all GeometryReferences that lead to a channel with DMXBreak "Overwrite"
    fn find_refs_to_overwrite(&self, modes: &[DMXMode]) -> HashSet<String> {
        let mut refs_to_overwrite = HashSet::new();

        for mode in modes {
            let overwrite_targets = overwrite_targets(mode);
            if overwrite_targets.is_empty() {
                continue;
            }

            for top_level in self.top_levels_of_mode(mode) {
                find_overwrite_refs_in_geometry(
                    &top_level.geometry, &self.geometries, &overwrite_targets, &mut Vec::new(), &mut refs_to_overwrite,
                );
            }
        }

        refs_to_overwrite
    }

    /// The geometry of the mode, or all top level geometries if it doesn't exist
    fn top_levels_of_mode(&self, mode: &DMXMode) -> &[TopLevelGeometry] {
        match self.geometries.iter().position(|g| g.geometry.name() == mode.geometry.as_str()) {
            Some(index) => &self.geometries[index..=index],
            None => &self.geometries,
        }
    }
}

/// Names of all geometries that have a channel with DMXBreak "Overwrite"
fn overwrite_targets(mode: &DMXMode) -> HashSet<&str> {
    mode.dmx_channels.dmx_channels.iter()
        .filter(|ch| ch.dmx_break == DMXBreak::Overwrite)
        .map(|ch| ch.geometry.as_str())
        .collect()
}

/// Returns true, if the item or anything below it is a target
fn find_overwrite_refs_in_geometry(
    item: &GeometryItem,
    all_geometries: &[TopLevelGeometry],
    targets: &HashSet<&str>,
    visited_top_levels: &mut Vec<String>,
    refs_to_overwrite: &mut HashSet<String>,
) -> bool {
    let mut leads_to_target = targets.contains(item.name().as_str());

    if let GeometryItem::GeometryReference(reference) = item {
        leads_to_target |= find_overwrite_refs_in_reference(
            reference, all_geometries, targets, visited_top_levels, refs_to_overwrite,
        );

        if leads_to_target {
            refs_to_overwrite.insert(reference.name.to_string());
        }
    }

    // A GeometryReference has no children
    for child in GeometryNameReference::children(item) {
        leads_to_target |= find_overwrite_refs_in_geometry(
            child, all_geometries, targets, visited_top_levels, refs_to_overwrite,
        );
    }

    leads_to_target
}

/// Continues the search in the referenced top level geometry, unless it is already being searched
fn find_overwrite_refs_in_reference(
    reference: &GeometryReference,
    all_geometries: &[TopLevelGeometry],
    targets: &HashSet<&str>,
    visited_top_levels: &mut Vec<String>,
    refs_to_overwrite: &mut HashSet<String>,
) -> bool {
    let name = reference.geometry.as_str();
    if visited_top_levels.iter().any(|visited| visited == name) {
        return false;
    }

    let Some(referenced) = reference.geometry.get_this_geometry(all_geometries) else {
        return false;
    };

    visited_top_levels.push(name.to_string());
    let leads_to_target = find_overwrite_refs_in_geometry(
        &referenced.geometry, all_geometries, targets, visited_top_levels, refs_to_overwrite,
    );
    visited_top_levels.pop();

    leads_to_target
}

fn apply_overwrites_to_geometries(
    geometries: &mut [TopLevelGeometry],
    refs_to_overwrite: &HashSet<String>,
) {
    for top_level in geometries {
        apply_overwrites_to_item(&mut top_level.geometry, refs_to_overwrite);
    }
}

fn apply_overwrites_to_item(
    item: &mut GeometryItem,
    refs_to_overwrite: &HashSet<String>,
) {
    if let GeometryItem::GeometryReference(reference) = item {
        if refs_to_overwrite.contains(reference.name.as_str()) {
            if let Some(last_break) = reference.dmx_break.last_mut() {
                last_break.dmx_break.to_overwrite();
            }
        }
    }

    for child in GeometryNameReference::children_mut(item).into_iter().flatten() {
        apply_overwrites_to_item(child, refs_to_overwrite);
    }
}

/// Marks for every top level geometry, if it is used by a DMX mode, by a GeometryReference, by both or not at all.
fn set_top_level_types(geometries: &mut [TopLevelGeometry], modes: &[DMXMode]) {
    let mut referenced = HashSet::new();
    for top_level in geometries.iter() {
        collect_referenced_names(&top_level.geometry, &mut referenced);
    }

    for top_level in geometries {
        let name = top_level.geometry.name();

        if modes.iter().any(|mode| mode.geometry.as_str() == name) {
            top_level.top_level_type.add_dmx();
        }
        if referenced.contains(&name) {
            top_level.top_level_type.add_geometry_referenced();
        }
    }
}

fn collect_referenced_names(item: &GeometryItem, referenced: &mut HashSet<String>) {
    if let GeometryItem::GeometryReference(reference) = item {
        referenced.insert(reference.geometry.to_string());
    }

    for child in GeometryNameReference::children(item) {
        collect_referenced_names(child, referenced);
    }
}

fn collect_geometry_names_from_top_level<'a>(
    top_level_geometries: impl Iterator<Item = &'a TopLevelGeometry>
) -> Result<(), String> {
    let mut seen = HashSet::new();
    collect_geometry_names(
        top_level_geometries.map(|g| &g.geometry),
        &mut seen,
    )
}

fn collect_geometry_names<'a>(
    geometries: impl Iterator<Item = &'a GeometryItem>, seen: &mut HashSet<String>
) -> Result<(), String> {
    for geometry in geometries {
        let name = geometry.name();
        if !seen.insert(name.clone()) {
            return Err(format!("Duplicate geometry name '{}'", name));
        }
        collect_geometry_names(GeometryNameReference::children(geometry), seen)?;
    }
    Ok(())
}

impl VerifySelf for LaserGeometry {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let warnings = self.verify_color()?;
        self.verify_beam_divergence()?;

        Ok(warnings)
    }
}

impl LaserGeometry {
    fn verify_color(&mut self) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings = Vec::new();

        match self.color_type {
            LaserColorType::RGB => {
                if self.color.discard_unverified() {
                    warnings.push(IgnoredExcessInformation(format!(
                        "Laser '{}' defines a 'Color' value, but its ColorType is 'RGB'. The 'Color' attribute is \
                        only required for 'SingleWaveLength' and will be ignored.", self.name
                    )));
                }
            }
            LaserColorType::SingleWaveLength => {
                if self.color.is_unspecified() {
                    return Err(format!(
                        "Laser '{}' has ColorType 'SingleWaveLength' but is missing the required 'Color' attribute.",
                        self.name
                    ));
                } else {
                    self.color.make_verified();
                }
            }
        }

        Ok(warnings)
    }

    fn verify_beam_divergence(&self) -> Result<(), String> {
        let (min, max) = (self.beam_divergence_min, self.beam_divergence_max);
        if min > max {
            return Err(format!(
                "Laser '{}' defines a BeamDivergenceMin ({}) that is greater than its BeamDivergenceMax ({}). \
                 This is physically invalid.",self.name, min, max
            ))
        }

        Ok(())
    }
}

impl VerifySelf for WiringObjectGeometry {
    fn verify_self(&mut self, roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings = Vec::new();

        warnings.extend(self.verify_consumer_properties());
        warnings.extend(self.verify_power_source_properties());
        warnings.extend(self.verify_fuse_properties());
        warnings.extend(self.remove_invalid_pin_patches(roots));

        Ok(warnings)
    }
}

impl WiringObjectGeometry {
    fn verify_consumer_properties(&mut self) -> Vec<VerifyWarning> {
        if self.component_type != WiringObjectComponentType::Consumer {
            return self.discard_consumer_properties();
        }

        self.electrical_payload.make_verified();
        self.voltage_range_min.make_verified();
        self.voltage_range_max.make_verified();
        self.frequency_range_min.make_verified();
        self.frequency_range_max.make_verified();
        self.cos_phi.make_verified();

        self.discard_inverted_ranges()
    }

    fn discard_consumer_properties(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        if self.electrical_payload.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "WiringObject '{}' defines 'ElectricalPayload', but ComponentType is not 'Consumer'. \
                Property will be ignored and removed.", self.name
            )));
        }
        if self.voltage_range_max.discard_unverified() | self.voltage_range_min.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "WiringObject '{}' defines voltage range properties, but ComponentType is not 'Consumer'. \
                Properties will be ignored and removed.", self.name
            )));
        }
        if self.frequency_range_max.discard_unverified() | self.frequency_range_min.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "WiringObject '{}' defines frequency range properties, but ComponentType is not 'Consumer'. \
                Properties will be ignored and removed.", self.name
            )));
        }
        if self.cos_phi.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "WiringObject '{}' defines 'CosPhi', but ComponentType is not 'Consumer'. \
                Property will be ignored and removed.", self.name
            )));
        }

        warnings
    }

    fn discard_inverted_ranges(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        warnings.extend(discard_inverted_range(
            &mut self.voltage_range_min, &mut self.voltage_range_max, "VoltageRange", &self.name
        ));
        warnings.extend(discard_inverted_range(
            &mut self.frequency_range_min, &mut self.frequency_range_max, "FrequencyRange", &self.name
        ));

        warnings
    }

    fn verify_power_source_properties(&mut self) -> Vec<VerifyWarning> {
        if self.component_type != WiringObjectComponentType::PowerSource {
            return self.discard_power_source_properties();
        }

        self.max_payload.make_verified();
        self.voltage.make_verified();

        Vec::new()
    }

    fn discard_power_source_properties(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        if self.max_payload.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "WiringObject '{}' defines 'MaxPayload', but ComponentType is not 'PowerSource'. Property will be \
                 ignored and removed.", self.name
            )));
        }
        if self.voltage.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "WiringObject '{}' defines 'Voltage', but ComponentType is not 'PowerSource'. Property will be \
                ignored and removed.", self.name
            )));
        }

        warnings
    }

    fn verify_fuse_properties(&mut self) -> Vec<VerifyWarning> {
        if self.component_type != WiringObjectComponentType::Fuse {
            return self.discard_fuse_properties();
        }

        self.fuse_current.make_verified();
        self.fuse_rating.make_verified();

        Vec::new()
    }

    fn discard_fuse_properties(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        if self.fuse_current.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "WiringObject '{}' defines 'FuseCurrent', but ComponentType is not 'Fuse'. Property will be \
                ignored and removed.", self.name
            )));
        }
        if self.fuse_rating.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "WiringObject '{}' defines 'FuseRating', but ComponentType is not 'Fuse'. Property will be \
                ignored and removed.", self.name
            )));
        }

        warnings
    }

    fn remove_invalid_pin_patches(&mut self, roots: &mut VerificationRoots) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        for patch in std::mem::take(&mut self.pin_patches) {
            match self.verify_pin_patch(&patch, roots) {
                Ok(()) => self.pin_patches.push(patch),
                Err(problem) => warnings.push(InvalidInformationDiscarded(format!(
                    "{} The PinPatch will be removed.", problem
                ))),
            }
        }

        warnings
    }

    fn verify_pin_patch(&self, patch: &PinPatchNode, roots: &mut VerificationRoots) -> Result<(), String> {
        self.verify_from_pin(patch)?;
        self.verify_pin_patch_target(patch, roots)
    }

    fn verify_from_pin(&self, patch: &PinPatchNode) -> Result<(), String> {
        if patch.from_pin > self.pin_count || patch.from_pin < 1 {
            return Err(format!(
                "WiringObject '{}' contains a PinPatch referencing FromPin '{}', which exceeds the allowed \
                PinCount range (1-{}).", self.name, patch.from_pin, self.pin_count
            ));
        }

        Ok(())
    }

    fn verify_pin_patch_target(&self, patch: &PinPatchNode, roots: &mut VerificationRoots) -> Result<(), String> {
        let Some(geometries) = roots.get_mut_from_type::<FixtureType>()
            .map(|fixture_type| &fixture_type.geometries.geometries)
        else {
            unreachable!();
        };

        let Some(GeometryItem::WiringObject(target)) = patch.to_wiring_object.get_this_geometry(geometries) else {
            return Err(format!(
                "WiringObject '{}' contains a PinPatch referencing target WiringObject '{}', \
                which could not be found in the geometry tree.", self.name, patch.to_wiring_object
            ));
        };

        if patch.to_pin > target.pin_count || patch.to_pin < 1 {
            return Err(format!(
                "WiringObject '{}' contains a PinPatch referencing ToPin '{}', which exceeds the \
                allowed PinCount range (1-{}) of target '{}'.",
                self.name, patch.to_pin, target.pin_count, patch.to_wiring_object
            ));
        }

        Ok(())
    }
}

/// Discards both values, if the minimum is greater than the maximum
fn discard_inverted_range(
    min: &mut InitAtVerification<Float>, max: &mut InitAtVerification<Float>, range_name: &str, owner: &Name
) -> Option<VerifyWarning> {
    let (min_value, max_value) = (*min.value()?, *max.value()?);
    if min_value <= max_value {
        return None;
    }

    *min = Unused;
    *max = Unused;

    Some(InvalidInformationDiscarded(format!(
        "WiringObject '{}' defines {}Min ({}) greater than {}Max ({}). This is physically invalid, both will be removed.",
        owner, range_name, min_value, range_name, max_value
    )))
}

impl VerifySelf for InventoryGeometry {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        if self.count >= 0 {
            return Ok(Vec::new());
        }

        let count = std::mem::take(&mut self.count);

        Ok(vec![FallbackUsed(format!(
            "Inventory '{}' has a Count of less than 0. This isn't technically against the Norm, but it doesn't make any \
             sense. How do you have {} of something? 0 will be used instead.", self.name, count
        ))])
    }
}

impl VerifySelf for StructureGeometry {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings = match self.cross_section_type {
            StructureCrossSectionType::Tube => self.verify_tube(),
            StructureCrossSectionType::TrussFramework => self.verify_truss_framework(),
        };

        if self.linked_geometry.is_none() {
            warnings.push(ConstraintIgnored(format!(
                "Structure '{}' has no LinkedGeometry, but it is required.", self.name
            )));
        }

        Ok(warnings)
    }
}

impl StructureGeometry {
    fn verify_tube(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        if self.truss_cross_section.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Structure '{}' defines a 'TrussCrossSection', but its CrossSectionType is 'Tube'. The \
                property is only valid for trusses and will be removed.", self.name
            )));
        }
        self.cross_section_height.make_verified();
        self.cross_section_wall_thickness.make_verified();

        warnings
    }

    fn verify_truss_framework(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        if self.cross_section_height.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Structure '{}' defines a 'CrossSectionHeight', but its CrossSectionType is 'TrussFramework'. \
                 The property is only valid for tubes and will be removed.", self.name
            )));
        }

        if self.cross_section_wall_thickness.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Structure '{}' defines a 'CrossSectionWallThickness', but its CrossSectionType is \
                'TrussFramework'. The property is only valid for tubes and will be removed.", self.name
            )));
        }

        self.truss_cross_section.make_verified();

        warnings
    }
}

impl VerifySelf for SupportGeometry {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        Ok(match self.support_type {
            SupportType::GroundSupport => self.verify_ground_support(),
            SupportType::Rope => self.verify_rope(),
        })
    }
}

impl SupportGeometry {
    fn verify_ground_support(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        // Rope-Eigenschaften bei GroundSupports bereinigen
        if self.rope_cross_section.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Support '{}' defines a 'RopeCrossSection', but its SupportType is 'GroundSupport'. This \
                property is only valid for ropes and will be removed.", self.name
            )));
        }

        if self.rope_offset.discard_unverified() {
            warnings.push(IgnoredExcessInformation(format!(
                "Support '{}' defines a 'RopeOffset', but its SupportType is 'GroundSupport'. This property is \
                 only valid for ropes and will be removed.", self.name
            )));
        }

        self.make_resistances_verified();

        warnings
    }

    fn verify_rope(&mut self) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        if self.discard_resistances() {
            warnings.push(IgnoredExcessInformation(format!(
                "Support '{}' defines one or more Resistance properties, but its SupportType is 'Rope'. These \
                properties are only valid for GroundSupports and will be removed.", self.name
            )));
        }

        self.rope_cross_section.make_verified();
        self.rope_offset.make_verified();

        warnings
    }

    fn make_resistances_verified(&mut self) {
        self.resistance_x.make_verified();
        self.resistance_y.make_verified();
        self.resistance_z.make_verified();
        self.resistance_xx.make_verified();
        self.resistance_yy.make_verified();
        self.resistance_zz.make_verified();
    }

    /// Returns true, if there was at least one resistance
    fn discard_resistances(&mut self) -> bool {
        self.resistance_x.discard_unverified() |
            self.resistance_y.discard_unverified() |
            self.resistance_z.discard_unverified() |
            self.resistance_xx.discard_unverified() |
            self.resistance_yy.discard_unverified() |
            self.resistance_zz.discard_unverified()
    }
}

impl VerifySelf for GeometryReference {
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        Ok(Vec::new())
    }
}

impl VerifySelf for DMXModes {
    /// Has to happen before the modes are verified, because they are cloned for looking up their ModeMasters
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        Ok(self.modes.iter_mut().flat_map(DMXMode::remove_fulfilled_mode_masters).collect())
    }
}

impl VerifySelf for DMXMode {
    fn verify_self(&mut self, roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let Some(fixture_type) = roots.get_mut_from_type::<FixtureType>() else {
            unreachable!();
        };

        for channel in &self.dmx_channels.dmx_channels {
            Self::verify_logical_channels(channel)?;
        }

        let channels = ModeChannels::find(self, &fixture_type.geometries.geometries)?;
        channels.verify_mode_masters()?;
        let is_clear = self.find_clear_relations(&channels);

        let mut warnings = channels.warnings;
        warnings.extend(self.remove_unclear_relations(is_clear));
        Ok(warnings)
    }
}

impl DMXMode {
    /// For every relation, whether it is clear which channels it connects
    fn find_clear_relations(&self, channels: &ModeChannels) -> Vec<bool> {
        self.relations.iter()
            .flat_map(|relations| &relations.dmx_channels)
            .map(|relation| channels.is_clear_relation(relation, self))
            .collect()
    }

    fn remove_unclear_relations(&mut self, is_clear: Vec<bool>) -> Vec<VerifyWarning> {
        let Some(relations) = &mut self.relations else {
            return Vec::new();
        };

        let (clear, unclear): (Vec<_>, Vec<_>) = std::mem::take(&mut relations.dmx_channels).into_iter()
            .zip(is_clear)
            .partition(|(_, is_clear)| *is_clear);
        relations.dmx_channels = clear.into_iter().map(|(relation, _)| relation).collect();

        unclear.into_iter()
            .map(|(relation, _)| InvalidInformationDiscarded(format!(
                "Relation '{}' from '{}' to '{}' is ambiguous, or one of the channels is not part of the DMXMode. The \
                 relation will be removed.", relation.name, relation.master, relation.follower
            )))
            .collect()
    }
}

impl VerifySelf for DMXRelations {
    fn verify_self(&mut self, roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings = Vec::new();

        self.dmx_channels.retain(|relation| {
            let is_valid = relation.master.is_resolvable(roots) && relation.follower.is_resolvable(roots);
            if !is_valid {
                warnings.push(InvalidInformationDiscarded(format!(
                    "Relation '{}' has an unknown Master '{}' or Follower '{}'. The relation will be removed.",
                    relation.name, relation.master, relation.follower
                )));
            }
            is_valid
        });

        Ok(warnings)
    }
}

impl VerifySelf for RDMSoftwareVersionID {
    fn verify_self(&mut self, roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut warnings = Vec::new();

        self.dmx_personality.retain(|personality| {
            let is_valid = personality.dmx_mode.is_resolvable(roots);
            if !is_valid {
                warnings.push(InvalidInformationDiscarded(format!(
                    "RDM personality {} has an unknown DMXMode '{}'. The personality will be removed.",
                    personality.value, personality.dmx_mode
                )));
            }
            is_valid
        });

        Ok(warnings)
    }
}

impl VerifySelf for DMXChannels {
    /// Only channels without a function can have the same name. References to it always find the first one.
    fn verify_self(&mut self, _roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let mut seen = HashSet::new();
        let mut shared_names = BTreeSet::new();

        for channel in &self.dmx_channels {
            let name = channel.name();
            if seen.insert(name.clone()) {
                continue;
            }
            if !channel.is_placeholder() {
                return Err(format!("DMXChannel name '{}' is not unique within DMXChannels", name));
            }
            shared_names.insert(name);
        }

        self.verify_masters_are_unique(&shared_names)?;

        Ok(shared_names.into_iter()
            .map(|name| ConstraintIgnored(format!("DMXChannel name '{}' is not unique, but has no function.", name)))
            .collect())
    }
}

impl DMXChannels {
    /// It would be unclear which of the channels has to have the value
    fn verify_masters_are_unique(&self, shared_names: &BTreeSet<String>) -> Result<(), String> {
        let ambiguous = self.dmx_channels.iter()
            .flat_map(|channel| &channel.logical_channels)
            .flat_map(|logical_channel| &logical_channel.channel_functions)
            .find(|function| function.mode_master.channel_name().is_some_and(|name| shared_names.contains(name)));

        match ambiguous {
            Some(function) => Err(format!(
                "ModeMaster '{}' of ChannelFunction '{}' is ambiguous, because there is more than one DMXChannel with \
                 this name", function.mode_master.path_string(), function.name
            )),
            None => Ok(()),
        }
    }
}

impl VerifySelf for DMXChannel {
    fn verify_self(&mut self, roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let Some(mode) = roots.get_mut_from_type::<DMXMode>() else {
            unreachable!();
        };

        let mut warnings = Vec::new();
        warnings.extend(self.find_missing_logical_channel());
        warnings.extend(self.find_deprecated_default());
        warnings.extend(self.distribute_default(mode)?);
        warnings.extend(self.verify_initial_function());

        if let Verified(path) = &mut self.initial_function {
            path.find_from_roots(roots);
        }

        Ok(warnings)
    }
}

impl DMXChannel {
    /// Whether the channel does nothing and only occupies its DMX offsets
    fn is_placeholder(&self) -> bool {
        self.logical_channels.first()
            .is_none_or(|logical_channel| ["NoFeature", "Dummy"].contains(&logical_channel.name().as_str()))
    }

    fn find_missing_logical_channel(&self) -> Option<VerifyWarning> {
        self.logical_channels.is_empty().then(|| ConstraintIgnored(format!(
            "DMXChannel '{}' has no LogicalChannel, but needs at least 1. It will do nothing.", self.name()
        )))
    }

    fn find_deprecated_default(&self) -> Option<VerifyWarning> {
        self.default.as_ref().map(|_| ConstraintIgnored(format!(
            "DMXChannel '{}' has a Default. This is only valid in GDTF 1.0, in later versions every ChannelFunction has \
             its own.", self.name()
        )))
    }

    /// In GDTF 1.0, the channel has the default instead of its functions. It is passed on to all functions that contain
    /// the value, and the first one of them is the InitialFunction, unless there already is one.
    fn distribute_default(&mut self, mode: &DMXMode) -> Result<Option<VerifyWarning>, String> {
        let Some(default) = self.default.clone() else {
            return Ok(None);
        };

        let byte_count = self.byte_count();
        let value = match default.to_resolution(byte_count) {
            Ok(value) => value,
            Err(problem) => return Ok(Some(InvalidInformationDiscarded(format!(
                "DMXChannel '{}' has an invalid Default, which will be ignored: {}", self.name(), problem
            )))),
        };

        if self.initial_function.is_unspecified() && let Some(path) = self.find_function_at(value, mode)? {
            self.initial_function = Unverified(path);
        }

        for logical_channel in &mut self.logical_channels {
            logical_channel.set_missing_defaults(&default, value, byte_count, mode)?;
        }

        Ok(None)
    }

    /// Path of the first function of the first logical channel that contains the DMX value
    fn find_function_at(&self, value: u32, mode: &DMXMode) -> Result<Option<NodePath<ChannelFunction>>, String> {
        let Some(logical_channel) = self.logical_channels.first() else {
            return Ok(None);
        };

        let ranges = logical_channel.dmx_ranges(self.byte_count(), mode)?;
        let function = logical_channel.channel_functions.iter().zip(ranges)
            .find(|(_, range)| range.contains(&value))
            .map(|(function, _)| function);

        Ok(function.map(|function| NodePath::new(vec![self.name(), logical_channel.name(), function.name()])))
    }

    /// Uses the default from the spec, if the InitialFunction is missing or not part of this channel
    fn verify_initial_function(&mut self) -> Option<VerifyWarning> {
        let warning = match self.initial_function.value() {
            Some(path) if self.contains_function(path) => {
                self.initial_function.make_verified();
                return None;
            }
            Some(path) => Some(FallbackUsed(format!(
                "InitialFunction '{}' is not a ChannelFunction of DMXChannel '{}'. The default will be used instead.",
                path, self.name()
            ))),
            None => None,
        };

        self.initial_function = self.default_initial_function().map_or(Unused, Verified);
        warning
    }

    fn contains_function(&self, path: &NodePath<ChannelFunction>) -> bool {
        let [channel_name, logical_channel_name, function_name] = path.names.as_slice() else {
            return false;
        };

        *channel_name == self.name() && self.logical_channels.iter()
            .filter(|logical_channel| logical_channel.name() == *logical_channel_name)
            .flat_map(|logical_channel| &logical_channel.channel_functions)
            .any(|function| function.name() == *function_name)
    }

    /// The first function of the first logical channel. None, if that has no functions.
    fn default_initial_function(&self) -> Option<NodePath<ChannelFunction>> {
        let logical_channel = self.logical_channels.first()?;
        let function = logical_channel.channel_functions.first()?;

        Some(NodePath::new(vec![self.name(), logical_channel.name(), function.name()]))
    }
}

impl VerifySelf for LogicalChannel {
    fn verify_self(&mut self, roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let byte_count = channel_byte_count(roots);
        let Some(mode) = roots.get_mut_from_type::<DMXMode>() else {
            unreachable!();
        };

        let ranges = self.dmx_ranges(byte_count, mode)?;
        self.verify_mode_containers(mode)?;
        self.gaps = self.find_gaps(byte_count, mode)?;

        for (function, range) in self.channel_functions.iter_mut().zip(ranges) {
            function.dmx_to = Verified(DmxValue::Mirroring { value: *range.end(), byte_count });
            function.make_mode_range_verified(mode)?;
        }

        Ok(self.gap_warning(&channel_name(roots)).into_iter().collect())
    }
}

impl LogicalChannel {
    fn gap_warning(&self, channel_name: &str) -> Option<VerifyWarning> {
        if self.gaps.is_empty() {
            return None;
        }

        let gaps: Vec<_> = self.gaps.iter().map(|gap| gap.to_string()).collect();
        Some(ConstraintIgnored(format!(
            "LogicalChannel '{}' of DMXChannel '{}' has no active function in these DMX ranges: {}",
            self.name(), channel_name, gaps.join(", ")
        )))
    }

    /// Sets the default of all functions that contain its value and have no own default
    fn set_missing_defaults(
        &mut self, default: &DmxValue, value: u32, byte_count: u8, mode: &DMXMode
    ) -> Result<(), String> {
        let ranges = self.dmx_ranges(byte_count, mode)?;

        for (function, range) in self.channel_functions.iter_mut().zip(ranges) {
            if range.contains(&value) && function.default.is_unspecified() {
                function.default = Unverified(default.clone());
            }
        }

        Ok(())
    }
}

/// Name of the DMXChannel that is currently verified
fn channel_name(roots: &mut VerificationRoots) -> String {
    let Some(channel) = roots.get_mut_from_type::<DMXChannel>() else {
        unreachable!();
    };
    channel.name()
}

/// Resolution of the DMXChannel that is currently verified
fn channel_byte_count(roots: &mut VerificationRoots) -> u8 {
    let Some(channel) = roots.get_mut_from_type::<DMXChannel>() else {
        unreachable!();
    };
    channel.byte_count()
}

/// Whether the DMXChannel that is currently verified has its own default, like in GDTF 1.0
fn has_channel_default(roots: &mut VerificationRoots) -> bool {
    roots.get_mut_from_type::<DMXChannel>().is_some_and(|channel| channel.default.is_some())
}

impl VerifySelf for ChannelFunction {
    fn verify_self(&mut self, roots: &mut VerificationRoots) -> Result<Vec<VerifyWarning>, String> {
        let byte_count = channel_byte_count(roots);
        let range = self.verified_dmx_range(byte_count)?;
        let mut warnings = Vec::new();

        warnings.extend(self.verify_default(&range, byte_count, has_channel_default(roots)));
        warnings.extend(self.remove_invalid_channel_sets(&range, byte_count));
        self.complete_channel_sets(*range.end(), byte_count)?;
        warnings.extend(self.remove_invalid_sub_channel_sets(roots));

        Ok(warnings)
    }
}

impl ChannelFunction {
    fn verified_dmx_range(&self, byte_count: u8) -> Result<RangeInclusive<u32>, String> {
        // The LogicalChannel is verified first and has already set dmx_to
        let Verified(dmx_to) = &self.dmx_to else {
            unreachable!();
        };

        Ok(self.dmx_from.to_resolution(byte_count)?..=dmx_to.to_resolution(byte_count)?)
    }

    /// Uses DMXFrom as Default, if the Default is missing or can't be used
    fn verify_default(&mut self, range: &RangeInclusive<u32>, byte_count: u8, has_channel_default: bool)
        -> Option<VerifyWarning>
    {
        let Some(problem) = self.find_default_problem(range, byte_count) else {
            self.default.make_verified();
            return None;
        };

        let hint = if has_channel_default && self.default.is_unspecified() {
            " In GDTF 1.0 this is normal, because the DMXChannel has the Default, but it is no longer valid in the \
             current version."
        } else {
            ""
        };

        self.default = Verified(self.dmx_from.clone());

        Some(FallbackUsed(format!(
            "ChannelFunction '{}' {}. Its DMXFrom will be used instead.{}", self.name, problem, hint
        )))
    }

    fn find_default_problem(&self, range: &RangeInclusive<u32>, byte_count: u8) -> Option<String> {
        let Some(default) = self.default.value() else {
            return Some("has no Default".into());
        };

        match default.to_resolution(byte_count) {
            Ok(default) if range.contains(&default) => None,
            Ok(default) => Some(format!(
                "has a Default ({}) outside of its range {}-{}", default, range.start(), range.end()
            )),
            Err(e) => Some(format!("has an invalid Default: {}", e)),
        }
    }

    fn remove_invalid_channel_sets(&mut self, range: &RangeInclusive<u32>, byte_count: u8) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();
        let mut previous_start = None;

        self.channel_sets.retain(|set| match set.verify_start(range, previous_start, byte_count) {
            Ok(start) => {
                previous_start = Some(start);
                true
            }
            Err(problem) => {
                warnings.push(InvalidInformationDiscarded(format!(
                    "ChannelSet '{}' of ChannelFunction '{}' {}. The set will be removed.",
                    set.name.as_ref().map_or("", Name::as_str), self.name, problem
                )));
                false
            }
        });

        warnings
    }

    fn remove_invalid_sub_channel_sets(&mut self, roots: &mut VerificationRoots) -> Vec<VerifyWarning> {
        let mut warnings = Vec::new();

        self.sub_channel_sets.retain(|set| {
            let is_valid = set.sub_physical_unit.is_resolvable(roots);
            if !is_valid {
                warnings.push(InvalidInformationDiscarded(format!(
                    "A SubChannelSet of ChannelFunction '{}' has an unknown SubPhysicalUnit '{}'. The set will be removed.",
                    self.name, set.sub_physical_unit
                )));
            }
            is_valid
        });

        warnings
    }

    /// Sets everything in the channel sets that depends on the function or on the next set. The sets have to be valid.
    fn complete_channel_sets(&mut self, function_end: u32, byte_count: u8) -> Result<(), String> {
        let mut end = function_end;

        for set in self.channel_sets.iter_mut().rev() {
            set.dmx_to = Verified(DmxValue::Mirroring { value: end, byte_count });
            set.inherit_physical_values(self.physical_from, self.physical_to);

            // Only the first set can start at 0, and there is no set before it that would need the end
            end = set.dmx_from.to_resolution(byte_count)?.saturating_sub(1);
        }

        Ok(())
    }
}

impl ChannelSet {
    /// Returns the first DMX value of the set, or why the set is invalid
    fn verify_start(
        &self, function_range: &RangeInclusive<u32>, previous_start: Option<u32>, byte_count: u8
    ) -> Result<u32, String> {
        let start = self.dmx_from.to_resolution(byte_count)
            .map_err(|e| format!("has an invalid DMXFrom: {}", e))?;

        if !function_range.contains(&start) {
            return Err(format!(
                "starts at {}, which is outside of the range {}-{} of the function",
                start, function_range.start(), function_range.end()
            ));
        }

        match previous_start {
            Some(previous) if start <= previous => Err(format!(
                "starts at {}, but the previous set already starts at {}", start, previous
            )),
            _ => Ok(start),
        }
    }

    fn inherit_physical_values(&mut self, physical_from: Float, physical_to: Float) {
        self.physical_from.verify_or_default(physical_from);
        self.physical_to.verify_or_default(physical_to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gdtf_xml_scheme::attribute_definitions::{AttributeDefinitions, FeatureGroups};
    use crate::gdtf_xml_scheme::geometries::{GeneralGeometry, GeometryReference, GeometryReferenceDmxBreak};
    use crate::parsing_helpers::{DMXAddress, DMXOffset, SemiUniqueBreak, Uint};
    use crate::parsing_helpers::defaults::{default_highlight_value, default_position};
    use crate::parsing_helpers::names_and_references::{combine_breaks, OptionalModelReference, TopLevelGeometryType};
    use crate::parsing_helpers::dmx_verification::tests::verify_gdtf;

    #[test]
    fn test_combine_breaks_overwrite() {
        let old = vec![GeometryReferenceDmxBreak {
            dmx_offset: DMXAddress::from_u32(10),
            dmx_break: SemiUniqueBreak::Overwrite(1),
        }];
        let new = vec![GeometryReferenceDmxBreak {
            dmx_offset: DMXAddress::from_u32(5),
            dmx_break: SemiUniqueBreak::Overwrite(2),
        }];
        let mut warnings = Vec::new();
        let combined = combine_breaks(Some(&old), &new, &mut warnings);

        assert!(warnings.is_empty());
        assert_eq!(combined.len(), 1);
        assert_eq!(combined[0].dmx_offset, DMXAddress::from_u32(14));
        assert_eq!(combined[0].dmx_break, SemiUniqueBreak::Overwrite(2));
    }

    #[test]
    fn test_geometry_reference_overwrites_on_path() {
        // Path: Base -> Ref1 (to Objekt1) -> Kind1 (to Objekt2) -> TargetBeam
        // Plus UnrelatedRef (to UnrelatedObj) which should NOT get overwritten.
        let mut geometries = Geometries {
            unknown_geometries: Vec::new(),
            geometries: vec![
                TopLevelGeometry {
                    geometry: GeometryItem::Geometry(GeneralGeometry {
                        name: Name::new("Base".into()).unwrap(),
                        model: OptionalModelReference(None),
                        position: default_position(),
                        children: vec![
                            GeometryItem::GeometryReference(GeometryReference {
                                name: Name::new("Ref1".into()).unwrap(),
                                position: default_position(),
                                geometry: TopLevelGeometryNameReference(Name::new("Objekt1".into()).unwrap()),
                                model: OptionalModelReference(None),
                                dmx_break: vec![
                                    GeometryReferenceDmxBreak {
                                        dmx_offset: DMXAddress::from_u32(1),
                                        dmx_break: SemiUniqueBreak::UniqueValue(1),
                                    },
                                    GeometryReferenceDmxBreak {
                                        dmx_offset: DMXAddress::from_u32(10),
                                        dmx_break: SemiUniqueBreak::UniqueValue(2),
                                    },
                                ],
                            }),
                            GeometryItem::GeometryReference(GeometryReference {
                                name: Name::new("UnrelatedRef".into()).unwrap(),
                                position: default_position(),
                                geometry: TopLevelGeometryNameReference(Name::new("UnrelatedObj".into()).unwrap()),
                                model: OptionalModelReference(None),
                                dmx_break: vec![
                                    GeometryReferenceDmxBreak {
                                        dmx_offset: DMXAddress::from_u32(1),
                                        dmx_break: SemiUniqueBreak::UniqueValue(1),
                                    },
                                ],
                            }),
                        ],
                    }),
                    top_level_type: Default::default(),
                },
                TopLevelGeometry {
                    geometry: GeometryItem::Geometry(GeneralGeometry {
                        name: Name::new("Objekt1".into()).unwrap(),
                        model: OptionalModelReference(None),
                        position: default_position(),
                        children: vec![
                            GeometryItem::GeometryReference(GeometryReference {
                                name: Name::new("Kind1".into()).unwrap(),
                                position: default_position(),
                                geometry: TopLevelGeometryNameReference(Name::new("Objekt2".into()).unwrap()),
                                model: OptionalModelReference(None),
                                dmx_break: vec![
                                    GeometryReferenceDmxBreak {
                                        dmx_offset: DMXAddress::from_u32(100),
                                        dmx_break: SemiUniqueBreak::UniqueValue(1),
                                    },
                                ],
                            }),
                        ],
                    }),
                    top_level_type: Default::default(),
                },
                TopLevelGeometry {
                    geometry: GeometryItem::Geometry(GeneralGeometry {
                        name: Name::new("Objekt2".into()).unwrap(),
                        model: OptionalModelReference(None),
                        position: default_position(),
                        children: vec![
                            GeometryItem::Geometry(GeneralGeometry {
                                name: Name::new("TargetBeam".into()).unwrap(),
                                model: OptionalModelReference(None),
                                position: default_position(),
                                children: vec![],
                            }),
                        ],
                    }),
                    top_level_type: Default::default(),
                },
                TopLevelGeometry {
                    geometry: GeometryItem::Geometry(GeneralGeometry {
                        name: Name::new("UnrelatedObj".into()).unwrap(),
                        model: OptionalModelReference(None),
                        position: default_position(),
                        children: vec![],
                    }),
                    top_level_type: Default::default(),
                },
            ],
        };

        let dmx_modes = DMXModes {
            modes: vec![
                DMXMode {
                    name: Name::new("Mode1".into()).unwrap(),
                    description: None,
                    geometry: TopLevelGeometryNameReference(Name::new("Base".into()).unwrap()),
                    dmx_channels: DMXChannels {
                        dmx_channels: vec![
                            DMXChannel {
                                dmx_break: DMXBreak::Overwrite,
                                offset: DMXOffset::default(),
                                initial_function: InitAtVerification::Unspecified,
                                default: None,
                                highlight: default_highlight_value(),
                                geometry: GeometryNameReference(Name::new("TargetBeam".into()).unwrap()),
                                logical_channels: vec![],
                            },
                        ],
                    },
                    relations: None,
                    ft_macros: None,
                },
            ],
        };

        let fixture_type = FixtureType {
            name: "TestFT".into(),
            short_name: None,
            long_name: None,
            manufacturer: "TestMfr".into(),
            description: None,
            fixture_type_id: "id".into(),
            thumbnail: None,
            thumbnail_offset_x: None,
            thumbnail_offset_y: None,
            ref_ft: None,
            can_have_children: false,
            attribute_definitions: AttributeDefinitions {
                activation_groups: None,
                feature_groups: FeatureGroups { feature_group: vec![] },
                attributes: Attributes { attributes: vec![] },
            },
            wheels: None,
            physical_descriptions: None,
            models: None,
            geometries: geometries.clone(),
            dmx_modes,
            revisions: None,
            ft_presets: None,
            protocols: None,
        };

        let mut roots = VerificationRoots::new();
        roots.push(Box::new(fixture_type));

        geometries.verify_self(&mut roots).unwrap();

        // 1. Check Ref1:
        // - break[0] (value 1) is still UniqueValue(1)
        // - break[1] (value 2) is the LAST break, so it MUST become Overwrite(2)
        let base = &geometries.geometries[0];
        if let GeometryItem::Geometry(ref base_geom) = base.geometry {
            if let GeometryItem::GeometryReference(ref r1) = base_geom.children[0] {
                assert_eq!(r1.name.as_str(), "Ref1");
                assert_eq!(r1.dmx_break[0].dmx_break, SemiUniqueBreak::UniqueValue(1));
                assert_eq!(r1.dmx_break[1].dmx_break, SemiUniqueBreak::Overwrite(2));
            } else {
                panic!("Expected GeometryReference Ref1");
            }

            // Check UnrelatedRef: not on the path, so stays UniqueValue
            if let GeometryItem::GeometryReference(ref uref) = base_geom.children[1] {
                assert_eq!(uref.name.as_str(), "UnrelatedRef");
                assert_eq!(uref.dmx_break[0].dmx_break, SemiUniqueBreak::UniqueValue(1));
            } else {
                panic!("Expected GeometryReference UnrelatedRef");
            }
        } else {
            panic!("Expected GeneralGeometry Base");
        }

        // 2. Check Kind1 (inside Objekt1):
        // - On the path to TargetBeam -> its last break MUST become Overwrite(1)
        let obj1 = &geometries.geometries[1];
        if let GeometryItem::Geometry(ref obj1_geom) = obj1.geometry {
            if let GeometryItem::GeometryReference(ref k1) = obj1_geom.children[0] {
                assert_eq!(k1.name.as_str(), "Kind1");
                assert_eq!(k1.dmx_break[0].dmx_break, SemiUniqueBreak::Overwrite(1));
            } else {
                panic!("Expected GeometryReference Kind1");
            }
        } else {
            panic!("Expected GeneralGeometry Objekt1");
        }
    }

    #[test]
    fn test_direct_geometry_reference_overwrite() {
        let mut geometries = Geometries {
            unknown_geometries: Vec::new(),
            geometries: vec![
                TopLevelGeometry {
                    geometry: GeometryItem::Geometry(GeneralGeometry {
                        name: Name::new("Base".into()).unwrap(),
                        model: OptionalModelReference(None),
                        position: default_position(),
                        children: vec![
                            GeometryItem::GeometryReference(GeometryReference {
                                name: Name::new("DirectRef".into()).unwrap(),
                                position: default_position(),
                                geometry: TopLevelGeometryNameReference(Name::new("ReferencedObj".into()).unwrap()),
                                model: OptionalModelReference(None),
                                dmx_break: vec![
                                    GeometryReferenceDmxBreak {
                                        dmx_offset: DMXAddress::from_u32(1),
                                        dmx_break: SemiUniqueBreak::UniqueValue(1),
                                    },
                                ],
                            }),
                        ],
                    }),
                    top_level_type: Default::default(),
                },
                TopLevelGeometry {
                    geometry: GeometryItem::Geometry(GeneralGeometry {
                        name: Name::new("ReferencedObj".into()).unwrap(),
                        model: OptionalModelReference(None),
                        position: default_position(),
                        children: vec![],
                    }),
                    top_level_type: Default::default(),
                },
            ],
        };

        let dmx_modes = DMXModes {
            modes: vec![
                DMXMode {
                    name: Name::new("Mode1".into()).unwrap(),
                    description: None,
                    geometry: TopLevelGeometryNameReference(Name::new("Base".into()).unwrap()),
                    dmx_channels: DMXChannels {
                        dmx_channels: vec![
                            DMXChannel {
                                dmx_break: DMXBreak::Overwrite,
                                offset: DMXOffset::default(),
                                initial_function: InitAtVerification::Unspecified,
                                default: None,
                                highlight: default_highlight_value(),
                                geometry: GeometryNameReference(Name::new("DirectRef".into()).unwrap()),
                                logical_channels: vec![],
                            },
                        ],
                    },
                    relations: None,
                    ft_macros: None,
                },
            ],
        };

        let fixture_type = FixtureType {
            name: "TestFT".into(),
            short_name: None,
            long_name: None,
            manufacturer: "TestMfr".into(),
            description: None,
            fixture_type_id: "id".into(),
            thumbnail: None,
            thumbnail_offset_x: None,
            thumbnail_offset_y: None,
            ref_ft: None,
            can_have_children: false,
            attribute_definitions: AttributeDefinitions {
                activation_groups: None,
                feature_groups: FeatureGroups { feature_group: vec![] },
                attributes: Attributes { attributes: vec![] },
            },
            wheels: None,
            physical_descriptions: None,
            models: None,
            geometries: geometries.clone(),
            dmx_modes,
            revisions: None,
            ft_presets: None,
            protocols: None,
        };

        let mut roots = VerificationRoots::new();
        roots.push(Box::new(fixture_type));

        geometries.verify_self(&mut roots).unwrap();

        let base = &geometries.geometries[0];
        if let GeometryItem::Geometry(ref base_geom) = base.geometry {
            if let GeometryItem::GeometryReference(ref dr) = base_geom.children[0] {
                assert_eq!(dr.name.as_str(), "DirectRef");
                assert_eq!(dr.dmx_break[0].dmx_break, SemiUniqueBreak::Overwrite(1));
            } else {
                panic!("Expected GeometryReference DirectRef");
            }
        }
    }

    /// Verifies the given geometries inside of a top level geometry and returns them
    fn verify_geometries(geometries: &str) -> Result<Vec<GeometryItem>, String> {
        verify_geometries_with_warnings(geometries).map(|(geometries, _)| geometries)
    }

    fn verify_geometries_with_warnings(geometries: &str) -> Result<(Vec<GeometryItem>, Vec<String>), String> {
        let (fixture_type, warnings) = verify_gdtf(&format!(r#"<Geometry Name="Base">{geometries}</Geometry>"#), "")?;
        let geometries = GeometryNameReference::children(&fixture_type.geometries.geometries[0].geometry).cloned().collect();
        Ok((geometries, warnings))
    }

    fn wiring_object(name: &str, attributes: &str, children: &str) -> String {
        format!(
            r#"<WiringObject Name="{name}" ConnectorType="Schuko" SignalType="Power" PinCount="3" SignalLayer="1"
                Orientation="Left" WireGroup="W" {attributes}>{children}</WiringObject>"#
        )
    }

    fn pin_patch(target: &str, from: i32, to: i32) -> String {
        format!(r#"<PinPatch ToWiringObject="{target}" FromPin="{from}" ToPin="{to}"/>"#)
    }

    #[test]
    fn invalid_pin_patches_are_removed() {
        let check = |invalid: String, expected: &str| {
            let input = wiring_object("In", r#"ComponentType="Input""#, &(pin_patch("Out", 1, 3) + &invalid));
            let output = wiring_object("Out", r#"ComponentType="Output""#, "");
            let (geometries, warnings) = verify_geometries_with_warnings(&(input + &output)).unwrap();

            let GeometryItem::WiringObject(input) = &geometries[0] else { panic!("Expected a WiringObject") };
            assert_eq!(input.pin_patches.len(), 1);
            assert_eq!(warnings.len(), 1, "{:?}", warnings);
            assert!(warnings[0].contains(expected), "{:?}", warnings);
        };

        check(pin_patch("Out", 4, 1), "FromPin '4'");
        check(pin_patch("Out", 1, 4), "ToPin '4'");
        check(pin_patch("Base", 1, 1), "could not be found");
        check(pin_patch("Missing", 1, 1), "could not be found");
    }

    #[test]
    fn inverted_consumer_ranges_are_removed() {
        let attributes = r#"ComponentType="Consumer" VoltageRangeMin="240" VoltageRangeMax="100" FrequencyRangeMin="50"
            FrequencyRangeMax="60""#;
        let (geometries, warnings) = verify_geometries_with_warnings(&wiring_object("C", attributes, "")).unwrap();

        let GeometryItem::WiringObject(consumer) = &geometries[0] else { panic!("Expected a WiringObject") };
        assert!(matches!((consumer.voltage_range_min, consumer.voltage_range_max), (Unused, Unused)));
        assert!(matches!((consumer.frequency_range_min, consumer.frequency_range_max), (Verified(50.0), Verified(60.0))));
        assert_eq!(warnings.len(), 1, "{:?}", warnings);
    }

    #[test]
    fn beam_values_are_verified() {
        let geometries = verify_geometries(
            r#"<Beam Name="B1" BeamAngle="10" FieldAngle="20"/>
            <Beam Name="B2" BeamType="Rectangle" ThrowRatio="2" RectangleRatio="3"/>"#
        ).unwrap();

        let [GeometryItem::Beam(round), GeometryItem::Beam(rectangle)] = &geometries[..] else {
            panic!("Expected two Beams")
        };
        assert!(matches!((round.beam_angle, round.field_angle), (Verified(10.0), Verified(20.0))));
        assert!(matches!((rectangle.throw_ratio, rectangle.rectangle_ratio), (Verified(2.0), Verified(3.0))));
    }

    #[test]
    fn invalid_geometry_values_use_defaults() {
        let (geometries, warnings) = verify_geometries_with_warnings(
            r#"<Beam Name="B" Model="Missing" BeamAngle="30" FieldAngle="20"/><Inventory Name="I" Count="-1"/>"#
        ).unwrap();

        let [GeometryItem::Beam(beam), GeometryItem::Inventory(inventory)] = &geometries[..] else {
            panic!("Expected a Beam and an Inventory")
        };
        assert_eq!(beam.model, OptionalModelReference(None));
        assert!(matches!((beam.beam_angle, beam.field_angle), (Verified(25.0), Verified(25.0))));
        assert_eq!(inventory.count, 0);
        assert_eq!(warnings.len(), 3, "{:?}", warnings);
    }

    #[test]
    fn duplicate_models_are_renamed() {
        let mut models: Models = quick_xml::de::from_str(
            r#"<Models><Model Name="Beam"/><Model Name="Beam"/><Model Name="Beam 2"/><Model Name="Beam"/></Models>"#
        ).unwrap();

        let warnings = models.verify_self(&mut VerificationRoots::new()).unwrap();
        assert_eq!(models.models.iter().map(Named::name).collect::<Vec<_>>(), ["Beam", "Beam 3", "Beam 2", "Beam 4"]);
        assert_eq!(warnings.len(), 2);
    }

    #[test]
    fn invalid_wheel_colors_become_white() {
        let mut slot: WheelSlot = quick_xml::de::from_str(r#"<Slot Name="S" Color="0.3,100,100"/>"#).unwrap();
        assert_eq!(slot.verify_self(&mut VerificationRoots::new()).unwrap().len(), 1);
        assert_eq!(slot.color, default_color_cie());

        let mut facet: PrismFacet = quick_xml::de::from_str(
            r#"<Facet Color="0.3,100,100" Rotation="{1,0,0}{0,1,0}{0,0,1}"/>"#
        ).unwrap();
        assert_eq!(facet.verify_self(&mut VerificationRoots::new()).unwrap().len(), 1);
        assert_eq!(facet.color, default_color_cie());
    }

    #[test]
    fn invalid_emitter_color_is_only_removed_with_wave_length() {
        let color_after_verify = |attributes: &str| {
            let xml = format!(r#"<Emitter Name="E" Color="0.3,100,100" {attributes}/>"#);
            let mut emitter: Emitter = quick_xml::de::from_str(&xml).unwrap();
            let warnings = emitter.verify_self(&mut VerificationRoots::new()).unwrap();
            (emitter.color, warnings.len())
        };

        assert!(matches!(color_after_verify(r#"DominantWaveLength="450""#), (None, 1)));
        assert!(matches!(color_after_verify(""), (Some(_), 0)));
    }

    #[test]
    fn wiring_object_can_mix_pin_patches_and_geometries() {
        let children = pin_patch("Out", 1, 1) + r#"<Beam Name="B" BeamAngle="10" FieldAngle="20"/>"# + &pin_patch("Out", 2, 2)
            + &wiring_object("Out", r#"ComponentType="Output""#, "");
        let geometries = verify_geometries(&wiring_object("In", r#"ComponentType="Input""#, &children)).unwrap();

        let GeometryItem::WiringObject(wiring_object) = &geometries[0] else { panic!("Expected a WiringObject") };
        assert_eq!((wiring_object.pin_patches.len(), wiring_object.children.len()), (2, 2));
        assert_eq!(wiring_object.connector_type.as_ref().unwrap().as_str(), "Schuko");
    }

    #[test]
    fn wiring_object_properties_are_verified() {
        let geometries = verify_geometries(&(
            wiring_object("C", r#"ComponentType="Consumer" CosPhi="0.9""#, "")
                + &wiring_object("P", r#"ComponentType="PowerSource" MaxPayLoad="100""#, "")
        )).unwrap();

        let [GeometryItem::WiringObject(consumer), GeometryItem::WiringObject(source)] = &geometries[..] else {
            panic!("Expected two WiringObjects")
        };
        assert!(matches!(consumer.cos_phi, Verified(0.9)));
        assert!(matches!(source.max_payload, Verified(100.0)));
    }

    #[test]
    fn laser_and_structure_attributes_are_parsed() {
        let geometries = verify_geometries(
            r#"<Laser Name="L" OutputStrength="5" BeamDiameter="0.01" BeamDivergenceMin="1" BeamDivergenceMax="2"
                ScanAnglePan="60" ScanAngleTilt="50" ScanSpeed="40">
                <Protocol Name="ILDA"/><Beam Name="B" BeamAngle="10" FieldAngle="20"/><Protocol Name="IDN"/>
            </Laser>
            <Structure Name="S" LinkedGeometry="Base" StructureType="Detail" CrossSectionType="Tube"/>"#
        ).unwrap();

        let [GeometryItem::Laser(laser), GeometryItem::Structure(structure)] = &geometries[..] else {
            panic!("Expected a Laser and a Structure")
        };
        assert_eq!((laser.output_strength, laser.beam_diameter, laser.scan_speed), (Some(5.0), 0.01, 40.0));
        assert_eq!((laser.protocols.len(), laser.children.len()), (2, 1));
        assert!(matches!(structure.cross_section_type, StructureCrossSectionType::Tube));
    }

    #[test]
    fn structure_properties_are_verified() {
        let structure = |cross_section_type: &str| {
            let xml = format!(
                r#"<Structure Name="S" LinkedGeometry="Base" StructureType="Detail" CrossSectionType="{cross_section_type}"
                    TrussCrossSection="T" CrossSectionHeight="2" CrossSectionWallThickness="1"/>"#
            );
            match verify_geometries(&xml).unwrap().remove(0) {
                GeometryItem::Structure(structure) => structure,
                other => panic!("Expected a Structure, got {:?}", other),
            }
        };

        let tube = structure("Tube");
        assert!(matches!(tube.truss_cross_section, Unused));
        assert!(matches!((tube.cross_section_height, tube.cross_section_wall_thickness), (Verified(2.0), Verified(1.0))));

        let truss = structure("TrussFramework");
        assert!(matches!(truss.truss_cross_section, Verified(_)));
        assert!(matches!((truss.cross_section_height, truss.cross_section_wall_thickness), (Unused, Unused)));
    }

    fn verify_attribute_color(color: &str) -> (Option<ColorCie>, usize) {
        let mut attribute: Attribute = quick_xml::de::from_str(&format!(
            r#"<Attribute Name="A" Pretty="A" Feature="G.F" Color="{color}"/>"#
        )).unwrap();
        let warnings = attribute.verify_self(&mut VerificationRoots::new()).unwrap();
        (attribute.color, warnings.len())
    }

    #[test]
    fn invalid_attribute_color_is_removed() {
        assert!(matches!(verify_attribute_color("0.3127,0.3290,100.0"), (Some(_), 0)));
        assert!(matches!(verify_attribute_color("0.3127,100.0,100.0"), (None, 1)));
        assert!(matches!(verify_attribute_color("-0.1,0.3290,100.0"), (None, 1)));
        assert!(matches!(verify_attribute_color("-nan(ind),-nan(ind),-nan(ind)"), (None, 1)));
        assert!(matches!(verify_attribute_color("0.3127,0.3290,-nan(ind)"), (None, 1)));
    }

    #[test]
    fn duplicate_attributes_are_removed() {
        let attribute = |name: &str, pretty: &str| format!(r#"<Attribute Name="{name}" Pretty="{pretty}" Feature="G.F"/>"#);
        let xml = attribute("A", "1") + &attribute("B", "1") + &attribute("A", "1") + &attribute("B", "2");
        let mut attributes: Attributes = quick_xml::de::from_str(&format!("<Attributes>{xml}</Attributes>")).unwrap();

        let warnings = attributes.verify_self(&mut VerificationRoots::new()).unwrap();
        let remaining: Vec<_> = attributes.attributes.iter().map(|a| (a.name.as_str(), a.pretty.as_str())).collect();
        assert_eq!(remaining, [("A", "1"), ("B", "1")]);
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].to_string().contains("identical") && warnings[1].to_string().contains("DIFFERENT"));
    }

    #[test]
    fn missing_feature_causes_a_warning() {
        let mut attribute: Attribute = quick_xml::de::from_str(r#"<Attribute Name="A" Pretty="A"/>"#).unwrap();
        let warnings = attribute.verify_self(&mut VerificationRoots::new()).unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].to_string().contains("has no Feature"));
    }

    #[test]
    fn missing_linked_geometry_causes_a_warning() {
        let structure = |linked: &str| format!(
            r#"<Structure Name="S" LinkedGeometry="{linked}" StructureType="Detail" CrossSectionType="Tube"
                CrossSectionHeight="2" CrossSectionWallThickness="1"/>"#
        );

        assert!(verify_geometries_with_warnings(&structure("Base")).unwrap().1.is_empty());
        let (_, warnings) = verify_geometries_with_warnings(&structure("")).unwrap();
        assert_eq!(warnings.len(), 1, "{:?}", warnings);
        assert!(warnings[0].contains("has no LinkedGeometry"));
        assert!(verify_geometries(&structure("Missing")).unwrap_err().contains("Missing not found"));
    }

    #[test]
    fn color_spaces_without_name_are_allowed() {
        let verify = |name: &str| {
            let mut descriptions: PhysicalDescriptions = quick_xml::de::from_str(&format!(
                r#"<PhysicalDescriptions><ColorSpace Name="{name}" Mode="sRGB"/><AdditionalColorSpaces>
                    <ColorSpace Name="{name}" Mode="sRGB"/></AdditionalColorSpaces></PhysicalDescriptions>"#
            )).unwrap();
            descriptions.verify_self(&mut VerificationRoots::new()).map(|warnings| warnings.len())
        };

        assert_eq!(verify(""), Ok(1));
        assert!(verify("A").unwrap_err().contains("Duplicate ColorSpace name 'A'"));
    }

    #[test]
    fn invalid_revisions_are_removed() {
        let verify = |attributes: &str| {
            let mut revisions: Revisions = quick_xml::de::from_str(&format!(
                r#"<Revisions><Revision Text="Valid" Date="2020-07-13T17:33:59"/><Revision Text="T" {attributes}/></Revisions>"#
            )).unwrap();
            let warnings = revisions.verify_self(&mut VerificationRoots::new()).unwrap();
            assert_eq!(revisions.revisions[0].text, "Valid");
            assert_eq!(revisions.revisions.len() + warnings.len(), 2);
            revisions.revisions.get(1).map(|revision| revision.user_id)
        };
        let with_user = |id: &str| verify(&format!(r#"Date="2020-07-13T17:33:59" UserID="{id}""#));

        assert_eq!(with_user("7"), Some(Some(7)));
        assert_eq!(with_user(&Uint::MAX.to_string()), Some(Some(Uint::MAX)));
        assert_eq!((with_user("0"), with_user("")), (Some(None), Some(None)));
        assert_eq!((with_user("-2147483616"), with_user("abc")), (None, None));

        for date in ["2026-05-26T18:14:37.729Z", "2026-08-14T09:20", "2018-15-17T16:00:00", "0-00-00T00:00:00", ""] {
            assert_eq!(verify(&format!(r#"Date="{date}""#)), None, "{}", date);
        }
        assert_eq!(verify(""), None);
    }

    #[test]
    fn test_top_level_types() {
        let mut geometries: Geometries = quick_xml::de::from_str(r#"
            <Geometries>
                <Geometry Name="OnlyMode">
                    <Axis Name="Yoke">
                        <GeometryReference Name="Ref1" Geometry="OnlyReferenced"/>
                        <GeometryReference Name="Ref2" Geometry="Both"/>
                    </Axis>
                </Geometry>
                <Geometry Name="OnlyReferenced"/>
                <Geometry Name="Both"/>
                <Geometry Name="Unused"/>
            </Geometries>"#).unwrap();
        let modes: DMXModes = quick_xml::de::from_str(r#"
            <DMXModes>
                <DMXMode Name="1" Geometry="OnlyMode"><DMXChannels/></DMXMode>
                <DMXMode Name="2" Geometry="Both"><DMXChannels/></DMXMode>
            </DMXModes>"#).unwrap();

        set_top_level_types(&mut geometries.geometries, &modes.modes);

        assert!(matches!(
            geometries.geometries.iter().map(|g| g.top_level_type).collect::<Vec<_>>()[..],
            [
                TopLevelGeometryType::DMXMode,
                TopLevelGeometryType::GeometryReferenced,
                TopLevelGeometryType::DMXModeAndGeometryReferenced,
                TopLevelGeometryType::Unreferenced,
            ]
        ));
    }
}

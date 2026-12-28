use std::any::Any;
use std::io::Cursor;
use bytes::Bytes;
use zip::ZipArchive;
use crate::gdtf_xml_scheme::FixtureType;
use crate::gdtf_xml_scheme::dmx_modes::FunctionGap;
use crate::parsing_helpers::{ColorCie, DMXOffset, Float, GdtfDate, Gender, Int, Uint};
use crate::parsing_helpers::names_and_references::{GeometryNameReference, ModeMasterNodePath, ModelReference, NodePath, OptionalModelReference, OptionalNodePath, ResolveNodePath, TopLevelGeometryNameReference};
use crate::parsing_helpers::names_and_references::PathResult::{Exists, InvalidRoot, Missing, PathWrong};
use crate::parsing_helpers::resources::{Resource, ResourceType};
use crate::parsing_helpers::resources::ResourceError::{NoFileFoundError, UnzipError};
use crate::parsing_helpers::verification::{InitAtVerification, VerificationRoots, Verify, VerifyWarning};
use crate::parsing_helpers::verification::VerifyWarning::{ConstraintIgnored, FallbackUsed, ValueCorrected};

fn verify_items<'a, I>(items: I, roots: &mut VerificationRoots, archive: &mut ZipArchive<Cursor<Bytes>>)
                       -> Result<Vec<VerifyWarning>, String> where I: IntoIterator<Item=&'a mut dyn Verify>
{
    let mut warnings = Vec::new();

    for item in items {
        warnings.extend(item.verify(roots, archive)?);
    }

    Ok(warnings)
}

impl<T: Verify + 'static> Verify for Vec<T> {
    fn verify(&mut self, roots: &mut VerificationRoots, archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        verify_items(self.iter_mut().map(|i| i as &mut dyn Verify), roots, archive)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl<T: Verify + 'static, const N: usize> Verify for [T; N] {
    fn verify(&mut self, roots: &mut VerificationRoots, archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        verify_items(self.iter_mut().map(|i| i as &mut dyn Verify), roots, archive)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl<T: Verify + 'static> Verify for Option<T> {
    fn verify(&mut self, roots: &mut VerificationRoots, archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        match self {
            Some(value) => value.verify(roots, archive),
            None => Ok(Vec::new()),
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}




impl Verify for String {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for bool {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for Float {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for Int {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for Uint {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for u32 {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for u16 {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for u8 {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for f32 {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for FunctionGap {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for DMXOffset {fn as_any_mut(&mut self) -> &mut dyn Any {self}}
impl Verify for GdtfDate {fn as_any_mut(&mut self) -> &mut dyn Any {self}}


impl ColorCie {
    /// Returns why the color can't be used. A Y that is out of range is no problem, because it can be clamped.
    pub(super) fn find_problem(&self) -> Option<String> {
        if !(0.0..=1.0).contains(&self.x) {
            Some(format!("CIExyY Error: x out of Range [0,1]. Got {}.", self.x))
        } else if !(0.0..=1.0).contains(&self.y) {
            Some(format!("CIExyY Error: y out of Range [0,1]. Got {}.", self.y))
        } else if self.yy.is_nan() {
            Some("CIExyY Error: Y is not a number.".into())
        } else {
            None
        }
    }

    /// Clamps Y to 0-100. Small rounding errors up to 101 don't cause a warning.
    fn clamp_brightness(&mut self) -> Option<VerifyWarning> {
        let original = self.yy;
        self.yy = original.clamp(0.0, 100.0);

        if (0.0..=101.0).contains(&original) {
            return None;
        }

        Some(ValueCorrected(format!("CIExyY Warning: Y out of Range [0,100]. Got {}. Clamped.", original)))
    }
}

impl Verify for ColorCie {
    fn verify(&mut self, _roots: &mut VerificationRoots, _archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        if let Some(problem) = self.find_problem() {
            return Err(problem);
        }

        Ok(self.clamp_brightness().into_iter().collect())
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl Verify for Gender {
    fn verify(&mut self, _roots: &mut VerificationRoots, _archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        let mut warnings = Vec::new();
        if !(-1..=1).contains(&self.0) {
            warnings.push(ConstraintIgnored(format!(
                "Invalid Gender. Must be between one of -1, 0 or 1, got {}", self.0
            )));
        }
        Ok(warnings)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl<T: ResourceType + 'static> Verify for Resource<T> {
    fn verify(&mut self, _roots: &mut VerificationRoots, archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        match self.get_file(archive) {
            Err(UnzipError(e)) => Err(format!("Unzip error: {}", e)),
            Err(NoFileFoundError) => Ok(vec![FallbackUsed(format!("File {} not found. Using default", self.0))]),
            Ok(_) => Ok(Vec::new())
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl<T: Verify + 'static> Verify for NodePath<T> where FixtureType: ResolveNodePath<T> {

    fn verify(&mut self, roots: &mut VerificationRoots, _archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        match self.get_from_roots(roots) {
            Exists(_) => Ok(Vec::new()),
            PathWrong => Err(format!("Invalid Node Path format: {}", self.0.join("."))),
            Missing => Err(format!("Unresolved NodePath: Target '{}' does not exist", self.0.join("."))),
            InvalidRoot => Err(format!("NodePath validation failed: GDTF root document context is missing: {}", self.0.join("."))),
        }
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl<T: Verify + 'static> Verify for OptionalNodePath<T> where FixtureType: ResolveNodePath<T> {
    fn verify(&mut self, roots: &mut VerificationRoots, archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        let mut warnings = Vec::new();

        if let Some(path) = &mut self.0 {
            match path.verify(roots, archive) {
                Ok(path_warnings) => {
                    warnings.extend(path_warnings);
                }
                Err(e) => {
                    warnings.push(FallbackUsed(format!(
                        "Optional NodePath reference failed validation and was removed. Original error: {}", e
                    )));

                    self.0 = None;
                }
            }
        }

        Ok(warnings)

    }

    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl Verify for ModeMasterNodePath {
    fn verify(&mut self, roots: &mut VerificationRoots, _archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        match self.get(roots) {
            Exists(_) => Ok(Vec::new()),
            PathWrong => Err(format!("Invalid Node Path format: {}", self.path_string())),
            Missing => Err(format!("Unresolved NodePath: Target '{}' does not exist", self.path_string())),
            InvalidRoot => Err(format!(
                "NodePath validation failed: GDTF root document context is missing: {}", self.path_string()
            )),
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl Verify for ModelReference {
    fn verify(&mut self, roots: &mut VerificationRoots, archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        let mut warnings = Vec::new();
        warnings.extend(self.0.verify(roots, archive)?);

        let model = roots.get_mut_from_type::<FixtureType>()
            .and_then(|fixture_type| fixture_type.models.as_ref())
            .and_then(|models| self.get_model(models));

        if model.is_some() {
            Ok(warnings)
        } else {
            Err(format!("Model {} not found", self))
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl Verify for OptionalModelReference {
    fn verify(&mut self, roots: &mut VerificationRoots, archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        match self.0.verify(roots, archive) {
            Ok(warnings) => Ok(warnings),
            Err(problem) => {
                self.0 = None;
                Ok(vec![FallbackUsed(format!("{}. The geometry will have no model.", problem))])
            }
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl Verify for GeometryNameReference {

    fn verify(&mut self, roots: &mut VerificationRoots, _archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        let Some(geometries) = roots.get_mut_from_type::<FixtureType>()
            .map(|fixture_type| &fixture_type.geometries.geometries)
        else {
            unreachable!();
        };

        if self.get_this_geometry(geometries).is_none() {
            Err(format!("Geometry {} not found", self))
        } else {
            Ok(Vec::new())
        }


        // None of the above ifs should fail, if the gdtf has been parsed correctly
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

impl Verify for TopLevelGeometryNameReference {
    fn verify(&mut self, roots: &mut VerificationRoots, _archive: &mut ZipArchive<Cursor<Bytes>>)
              -> Result<Vec<VerifyWarning>, String>
    {
        let Some(geometries) = roots.get_mut_from_type::<FixtureType>()
            .map(|fixture_type| &fixture_type.geometries.geometries)
        else {
            unreachable!();
        };

        if self.get_this_geometry(geometries).is_some() {
            Ok(Vec::new())
        } else {
            Err(format!("Top-Level-Geometry {} not found", self))
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}
impl<T> Verify for InitAtVerification<T> where T: Verify + 'static {
    fn as_any_mut(&mut self) -> &mut dyn Any {self}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cie_brightness_is_clamped_with_tolerance() {
        for (original, expected, has_warning) in [
            (0.0, 0.0, false), (100.0, 100.0, false), (100.000013, 100.0, false), (101.0, 100.0, false),
            (101.1, 100.0, true), (-1.0, 0.0, true),
        ] {
            let mut color = ColorCie { x: 0.3127, y: 0.329, yy: original };
            assert_eq!(color.clamp_brightness().is_some(), has_warning, "Y = {}", original);
            assert_eq!(color.yy, expected);
        }
    }
}

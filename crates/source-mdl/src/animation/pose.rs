use super::blend::{calc_pose_single, parameter_value, simple_spline};
use super::math;
use super::{AnimationFlags, AutoLayerFlags, Sequence};
use crate::mdl::Bone;
use crate::{Mat3x4, Mdl, Quat, Vec3};

/// Auto layers can point back at their own sequence and studiomdl doesn't stop that, so recursion stops here
const MAX_LAYER_DEPTH: usize = 8;

/// A bone relative to its parent
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BoneTransform {
    pub position: Vec3,
    pub rotation: Quat,
}

impl BoneTransform {
    pub(crate) const IDENTITY: Self = Self { position: [0.0; 3], rotation: math::IDENTITY_QUAT };

    pub(crate) fn rest(bone: &Bone) -> Self {
        Self { position: bone.position, rotation: bone.rotation_quat }
    }
}

/// Where every bone sits relative to its parent, built up like the engine's `AccumulatePose`
///
/// Keep one `Pose` per model instance and [`Pose::reset`] it every frame:
/// blending reuses buffers the pose keeps around, so a playing model stops allocating after its first frame
#[derive(Debug, Clone, Default)]
pub struct Pose {
    /// Same order as [`Mdl::bones`]
    pub bones: Vec<BoneTransform>,
    spare: Spare,
}

impl PartialEq for Pose {
    fn eq(&self, other: &Self) -> bool {
        self.bones == other.bones
    }
}

impl Pose {
    /// The skeleton as authored, with no animation applied
    pub fn rest(mdl: &Mdl) -> Self {
        let mut pose = Self::default();
        pose.reset(mdl);
        pose
    }

    /// Back to the rest pose, in place
    pub fn reset(&mut self, mdl: &Mdl) {
        self.bones.clear();
        self.bones.extend(mdl.bones.iter().map(BoneTransform::rest));
    }

    /// The rest pose with one sequence played over it at full weight
    pub fn from_sequence(mdl: &Mdl, sequence: usize, cycle: f32, parameters: &[f32]) -> Self {
        let mut pose = Self::rest(mdl);
        pose.accumulate(mdl, sequence, cycle, 1.0, parameters);
        pose
    }

    /// Plays `sequence` over the current pose, the engine's `AccumulatePose`
    ///
    /// A regular sequence blends in by `weight`, a delta sequence adds `weight` of itself on top, so crossfades and gestures are just more calls.
    /// `cycle` runs 0..1 over the sequence: looping ones wrap anything outside, the rest clamp, so `seconds * Mdl::cycle_rate` works as is.
    /// `parameters` are pose parameter values in QC units, indexed like [`Mdl::pose_parameters`]; missing ones take their default, `&[]` is fine.
    /// An unknown sequence or animation data that is not loaded leaves the pose as it was
    pub fn accumulate(&mut self, mdl: &Mdl, sequence: usize, cycle: f32, weight: f32, parameters: &[f32]) {
        accumulate(mdl, &mut self.bones, &mut self.spare, sequence, cycle, weight, parameters, 0);
    }

    /// Model-space matrix of every bone into `out`, one per bone in [`Mdl::bones`]
    pub fn world_into(&self, mdl: &Mdl, out: &mut [Mat3x4]) {
        // Single pass in file order; studiomdl writes parents before their children
        for (index, bone) in mdl.bones.iter().enumerate().take(out.len()) {
            let transform = self
                .bones
                .get(index)
                .copied()
                .unwrap_or_else(|| BoneTransform::rest(bone));
            let local = math::compose(transform.rotation, transform.position);
            out[index] = match bone.parent {
                Some(parent) if parent < index => math::concat(out[parent], local),
                // Parent after its child? studiomdl never writes that, but if some tool does, the bone just becomes a root
                _ => local,
            };
        }
    }

    /// `world * poseToBone` for every bone into `out`, what skinning wants: GPU bone palettes or [`crate::GeometryOptions::skinning`].
    /// VVD vertices are in model space, so at rest these are identities
    pub fn skinning_into(&self, mdl: &Mdl, out: &mut [Mat3x4]) {
        self.world_into(mdl, out);
        for (matrix, bone) in out.iter_mut().zip(&mdl.bones) {
            *matrix = math::concat(*matrix, bone.pose_to_bone);
        }
    }

    /// [`Pose::world_into`] into a new vector
    pub fn world(&self, mdl: &Mdl) -> Vec<Mat3x4> {
        let mut out = vec![math::IDENTITY; mdl.bones.len()];
        self.world_into(mdl, &mut out);
        out
    }

    /// [`Pose::skinning_into`] into a new vector
    pub fn skinning(&self, mdl: &Mdl) -> Vec<Mat3x4> {
        let mut out = vec![math::IDENTITY; mdl.bones.len()];
        self.skinning_into(mdl, &mut out);
        out
    }
}

/// Scratch bone buffers, the engine's `g_VectorPool`/`g_QuaternionPool`
#[derive(Debug, Clone, Default)]
pub(super) struct Spare(Vec<Vec<BoneTransform>>);

impl Spare {
    /// A buffer holding the rest pose
    pub(super) fn take(&mut self, mdl: &Mdl) -> Vec<BoneTransform> {
        let mut bones = self.0.pop().unwrap_or_default();
        bones.clear();
        bones.extend(mdl.bones.iter().map(BoneTransform::rest));
        bones
    }

    pub(super) fn give(&mut self, bones: Vec<BoneTransform>) {
        self.0.push(bones);
    }
}

#[allow(clippy::too_many_arguments)]
fn accumulate(
    mdl: &Mdl,
    bones: &mut [BoneTransform],
    spare: &mut Spare,
    index: usize,
    cycle: f32,
    weight: f32,
    parameters: &[f32],
    depth: usize,
) {
    if depth > MAX_LAYER_DEPTH {
        return;
    }
    let Some(sequence) = mdl.sequences.get(index) else {
        return;
    };
    let weight = if weight.is_nan() { 0.0 } else { weight.clamp(0.0, 1.0) };

    let mut layer = spare.take(mdl);
    if calc_pose_single(mdl, sequence, cycle, parameters, &mut layer, spare) {
        if sequence.flags.contains(AnimationFlags::LOCAL) {
            add_layers(mdl, &mut layer, spare, sequence, cycle, 1.0, parameters, depth, true);
        }
        slerp_bones(sequence, bones, &layer, weight);
    }
    spare.give(layer);

    add_layers(mdl, bones, spare, sequence, cycle, weight, parameters, depth, false);
}

/// `SlerpBones`: blends `layer` into `bones` by `s` times each bone's weight in the sequence
fn slerp_bones(sequence: &Sequence, bones: &mut [BoneTransform], layer: &[BoneTransform], s: f32) {
    if s <= 0.0 {
        return;
    }
    
    // todo: STUDIO_WORLD sequences blend in world space in the engine, here they blend like everything else
    let delta = sequence.flags.contains(AnimationFlags::DELTA);
    let post = sequence.flags.contains(AnimationFlags::POST);

    for (bone, (slot, layer)) in bones.iter_mut().zip(layer).enumerate() {
        let s2 = s * sequence.bone_weight(bone);
        if s2 <= 0.0 {
            continue;
        }

        if delta {
            slot.rotation = if post {
                math::multiply_scaled(slot.rotation, s2, layer.rotation)
            } else {
                math::scale_then_multiply(s2, layer.rotation, slot.rotation)
            };
            slot.position = [0, 1, 2].map(|axis| slot.position[axis] + layer.position[axis] * s2);
        } else {
            slot.rotation = math::slerp(layer.rotation, slot.rotation, 1.0 - s2);
            slot.position = math::lerp(slot.position, layer.position, s2);
        }
    }
}

/// `AddSequenceLayers`, or `AddLocalLayers` when `local` is set
#[allow(clippy::too_many_arguments)]
fn add_layers(
    mdl: &Mdl,
    bones: &mut [BoneTransform],
    spare: &mut Spare,
    sequence: &Sequence,
    cycle: f32,
    weight: f32,
    parameters: &[f32],
    depth: usize,
    local: bool,
) {
    for layer in &sequence.auto_layers {
        if layer.flags.contains(AutoLayerFlags::LOCAL) != local {
            continue;
        }

        let mut layer_cycle = cycle;
        let mut layer_weight = weight;

        if layer.start != layer.end {
            // Local layers always ramp on the parent's cycle, the engine doesn't even look at the pose flag there
            let by_pose = !local && layer.flags.contains(AutoLayerFlags::POSE);
            let position = if by_pose {
                layer
                    .parameter
                    .and_then(|index| parameter_value(mdl, index, parameters))
                    .unwrap_or(0.0)
            } else {
                cycle
            };
            if position < layer.start || position >= layer.end {
                continue;
            }

            let mut s = 1.0;
            if position < layer.peak && layer.start != layer.peak {
                s = (position - layer.start) / (layer.peak - layer.start);
            } else if position > layer.tail && layer.end != layer.tail {
                s = (layer.end - position) / (layer.end - layer.tail);
            }
            if layer.flags.contains(AutoLayerFlags::SPLINE) {
                s = simple_spline(s).clamp(0.0, 1.0);
            }

            layer_weight = if layer.flags.contains(AutoLayerFlags::XFADE) && position > layer.tail {
                (s * weight) / (1.0 - weight + s * weight)
            } else if layer.flags.contains(AutoLayerFlags::NO_BLEND) {
                s
            } else {
                weight * s
            };

            if !by_pose {
                layer_cycle = (cycle - layer.start) / (layer.end - layer.start);
            }
        } else if !local && layer.start == 0.0 && layer.flags.contains(AutoLayerFlags::POSE) {
            let Some(value) = layer
                .parameter
                .and_then(|index| parameter_value(mdl, index, parameters))
            else {
                continue;
            };
            let mut s = (value - layer.peak) / (layer.tail - layer.peak);
            s = if s.is_nan() { 0.0 } else { s.clamp(0.0, 1.0) };
            if layer.flags.contains(AutoLayerFlags::SPLINE) {
                s = simple_spline(s).clamp(0.0, 1.0);
            }
            layer_weight = weight * s;
        }

        accumulate(mdl, bones, spare, layer.sequence, layer_cycle, layer_weight, parameters, depth + 1);
    }
}

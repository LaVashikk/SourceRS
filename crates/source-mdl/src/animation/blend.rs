//! The blend grid of one sequence and the pose parameters driving it, `CalcPoseSingle` and friends from bone_setup.cpp and bone_utils.cpp

use super::math;
use super::pose::{BoneTransform, Spare};
use super::sample::calc_animation;
use super::{AnimationFlags, AutoLayerFlags, PoseParameter, Sequence};
use crate::Mdl;

/// `Studio_SetPoseParameter`: a value in QC units to 0..1 over the parameter range
pub(super) fn normalized(parameter: &PoseParameter, value: f32) -> f32 {
    let value = wrap(parameter, value);
    let normalized = (value - parameter.start) / (parameter.end - parameter.start);
    if normalized.is_nan() { 0.0 } else { normalized.clamp(0.0, 1.0) }
}

fn wrap(parameter: &PoseParameter, value: f32) -> f32 {
    if parameter.loop_range == 0.0 {
        return value;
    }

    let wrap = (parameter.start + parameter.end) / 2.0 + parameter.loop_range / 2.0;
    let shift = parameter.loop_range - wrap;
    value - parameter.loop_range * ((value + shift) / parameter.loop_range).floor()
}

/// Normalized value of pose parameter `index`, its default when `parameters` is too short
pub(super) fn parameter(mdl: &Mdl, index: usize, parameters: &[f32]) -> f32 {
    let Some(parameter) = mdl.pose_parameters.get(index) else {
        return 0.0;
    };

    let value = parameters
        .get(index)
        .copied()
        .unwrap_or_else(|| parameter.default_value());

    normalized(parameter, value)
}

/// Same as [`parameter`], but back in QC units after the clamp
pub(super) fn parameter_value(mdl: &Mdl, index: usize, parameters: &[f32]) -> Option<f32> {
    let range = mdl.pose_parameters.get(index)?;
    Some(parameter(mdl, index, parameters) * (range.end - range.start) + range.start)
}

/// `Studio_LocalPoseParameter`: the grid cell along one axis and how far into the next one we are
fn local_parameter(mdl: &Mdl, sequence: &Sequence, axis: usize, parameters: &[f32]) -> (usize, f32) {
    let Some(blend) = &sequence.blend_axes[axis] else {
        return (0, 0.0);
    };
    let Some(range) = mdl.pose_parameters.get(blend.parameter) else {
        return (0, 0.0);
    };

    // hmmmm valve wraps the ALREADY normalized value here, does nothing for any sane range so whatever, ported as is
    let value = wrap(range, parameter(mdl, blend.parameter, parameters));
    let size = sequence.blend_size[axis];

    if blend.keys.is_empty() {
        let span = range.end - range.start;
        let local_start = (blend.start - range.start) / span;
        let local_end = (blend.end - range.start) / span;
        let mut setting = clamp01((value - local_start) / (local_end - local_start));

        let mut index = 0;
        if size > 2 {
            index = ((setting * (size - 1) as f32) as usize).min(size - 2);
            setting = setting * (size - 1) as f32 - index as f32;
        }

        return (index, setting);
    }

    let value = value * (range.end - range.start) + range.start;
    let key = |index: usize| blend.keys.get(index).copied().unwrap_or(0.0);
    let mut index = 0;
    loop {
        let setting = (value - key(index)) / (key(index + 1) - key(index));
        if index + 2 < size && setting > 1.0 {
            index += 1;
            continue;
        }
        
        return (index, clamp01(setting));
    }
}

#[inline]
fn clamp01(value: f32) -> f32 {
    if value.is_nan() { 0.0 } else { value.clamp(0.0, 1.0) }
}

/// `mstudioseqdesc_t::anim`: grid lookup with both coordinates clamped to the grid
fn grid(sequence: &Sequence, x: usize, y: usize) -> usize {
    let [width, height] = sequence.blend_size;
    let x = x.min(width.saturating_sub(1));
    let y = y.min(height.saturating_sub(1));
    
    sequence
        .animations
        .get(y * width + x)
        .copied()
        .unwrap_or(0)
}

fn all_zeros(mdl: &Mdl, sequence: &Sequence, x: usize, y: usize) -> bool {
    mdl.animations
        .get(grid(sequence, x, y))
        .is_some_and(|animation| animation.flags.contains(AnimationFlags::ALL_ZEROS))
}

/// Where the engine wants the cycle to be: looping wraps, everything else clamps
fn normalize_cycle(mdl: &Mdl, sequence: &Sequence, cycle: f32, parameters: &[f32]) -> f32 {
    // todo: STUDIO_REALTIME runs off the engine clock, we don't have one so it plays like any other sequence
    let cycle = if sequence.flags.contains(AnimationFlags::CYCLE_POSE) {
        sequence
            .cycle_parameter
            .map_or(0.0, |index| parameter(mdl, index, parameters))
    } else if (0.0..1.0).contains(&cycle) {
        cycle
    } else if sequence.flags.contains(AnimationFlags::LOOPING) {
        let cycle = cycle.fract();
        if cycle < 0.0 { cycle + 1.0 } else { cycle }
    } else {
        cycle.clamp(0.0, 1.0)
    };

    if cycle.is_finite() { cycle } else { 0.0 }
}

/// `CalcPoseSingle`: the sequence's own pose into `out`.
/// False when it comes out as an all-zero delta, which then has nothing to add
pub(super) fn calc_pose_single(
    mdl: &Mdl,
    sequence: &Sequence,
    cycle: f32,
    parameters: &[f32],
    out: &mut [BoneTransform],
    spare: &mut Spare,
) -> bool {
    let (i0, s0) = local_parameter(mdl, sequence, 0, parameters);
    let (i1, s1) = local_parameter(mdl, sequence, 1, parameters);
    let cycle = normalize_cycle(mdl, sequence, cycle, parameters);

    let calc = |out: &mut [BoneTransform], x: usize, y: usize| calc_animation(mdl, sequence, grid(sequence, x, y), cycle, out);
    let mut second = spare.take(mdl);

    // Corners of the grid cell get special cases so a pose sitting exactly on one costs a single animation
    let low = |s: f32| s < 0.001;
    let high = |s: f32| s > 0.999;
    
    // todo: freaking shit, its so bad rn...
    let mut result = true;
    if low(s0) || high(s0) {
        let x = if low(s0) { i0 } else { i0 + 1 };
        if low(s1) {
            if all_zeros(mdl, sequence, x, i1) {
                result = false;
            } else {
                calc(out, x, i1);
            }
        } else if high(s1) {
            calc(out, x, i1 + 1);
        } else {
            calc(out, x, i1);
            calc(&mut second, x, i1 + 1);
            blend_bones(mdl, sequence, out, &second, s1);
        }
    } else if low(s1) {
        if all_zeros(mdl, sequence, i0 + 1, i1) {
            calc(out, i0, i1);
            scale_bones(sequence, out, 1.0 - s0);
        } else if all_zeros(mdl, sequence, i0, i1) {
            calc(out, i0 + 1, i1);
            scale_bones(sequence, out, s0);
        } else {
            calc(out, i0, i1);
            calc(&mut second, i0 + 1, i1);
            blend_bones(mdl, sequence, out, &second, s0);
        }
    } else if high(s1) {
        calc(out, i0, i1 + 1);
        calc(&mut second, i0 + 1, i1 + 1);
        blend_bones(mdl, sequence, out, &second, s0);
    } else {
        // anim_3wayblend is on by default: the cell is cut into two triangles and only three corners get blended
        let (corners, weights) = three_way(i0, i1, s0, s1);
        let corner = |n: usize| corners[n];
        calc(out, corner(0).0, corner(0).1);
        if weights[1] < 0.001 {
            calc(&mut second, corner(2).0, corner(2).1);
            blend_bones(mdl, sequence, out, &second, weights[2] / (weights[0] + weights[2]));
        } else {
            calc(&mut second, corner(1).0, corner(1).1);
            blend_bones(mdl, sequence, out, &second, weights[1] / (weights[0] + weights[1]));
            calc(&mut second, corner(2).0, corner(2).1);
            blend_bones(mdl, sequence, out, &second, weights[2]);
        }
    }

    spare.give(second);
    result
}

/// `Calc3WayBlendIndices`: three grid corners of the triangle the setting falls in, and their weights
fn three_way(i0: usize, i1: usize, s0: f32, s1: f32) -> ([(usize, usize); 3], [f32; 3]) {
    let even = (i0 + i1) % 2 == 0;
    let (offsets, mut weights) = if even {
        if s0 > s1 {
            ([(0, 0), (1, 0), (1, 1)], [1.0 - s0, s0 - s1, 0.0])
        } else {
            ([(1, 1), (0, 1), (0, 0)], [s0, s1 - s0, 0.0])
        }
    } else if s0 + s1 > 1.0 {
        ([(1, 0), (1, 1), (0, 1)], [1.0 - s1, s0 - 1.0 + s1, 0.0])
    } else {
        ([(0, 1), (0, 0), (1, 0)], [s1, 1.0 - s0 - s1, 0.0])
    };

    // clamp the diagonal
    if weights[1] < 0.001 {
        weights[1] = 0.0;
    }
    weights[2] = 1.0 - weights[0] - weights[1];
    (offsets.map(|(x, y)| (i0 + x, i1 + y)), weights)
}

/// `BlendBones`: `s` of the way from `out` to `other`, for bones the sequence has a weight for
fn blend_bones(mdl: &Mdl, sequence: &Sequence, out: &mut [BoneTransform], other: &[BoneTransform], s: f32) {
    if s <= 0.0 {
        return;
    }

    for (bone, (slot, other)) in out.iter_mut().zip(other).enumerate().take(mdl.bones.len()) {
        if sequence.bone_weight(bone) <= 0.0 {
            continue;
        }
        if s >= 1.0 {
            *slot = *other;
            continue;
        }

        slot.rotation = math::blend(other.rotation, slot.rotation, 1.0 - s);
        slot.position = math::lerp(slot.position, other.position, s);
    }
}

/// `ScaleBones`: shrinks a delta pose towards nothing
fn scale_bones(sequence: &Sequence, out: &mut [BoneTransform], s: f32) {
    for (bone, slot) in out.iter_mut().enumerate() {
        if sequence.bone_weight(bone) <= 0.0 {
            continue;
        }

        slot.rotation = math::identity_blend(slot.rotation, 1.0 - s);
        slot.position = slot.position.map(|value| value * s);
    }
}

/// `SimpleSpline`, the ease-in ease-out curve of auto layer ramps
pub(super) fn simple_spline(value: f32) -> f32 {
    let squared = value * value;
    3.0 * squared - 2.0 * squared * value
}

/// `Studio_SeqAnims` turned into cycles per second: the four grid corners weighted like a bilinear blend
fn grid_rate(mdl: &Mdl, sequence: &Sequence, parameters: &[f32]) -> f32 {
    let (i0, s0) = local_parameter(mdl, sequence, 0, parameters);
    let (i1, s1) = local_parameter(mdl, sequence, 1, parameters);
    let corners = [
        (i0, i1, (1.0 - s0) * (1.0 - s1)),
        (i0 + 1, i1, s0 * (1.0 - s1)),
        (i0, i1 + 1, (1.0 - s0) * s1),
        (i0 + 1, i1 + 1, s0 * s1),
    ];

    corners
        .into_iter()
        .filter(|&(_, _, weight)| weight > 0.0)
        .filter_map(|(x, y, weight)| Some((mdl.animations.get(grid(sequence, x, y))?, weight)))
        .filter(|(animation, _)| animation.frame_count > 1)
        .map(|(animation, weight)| animation.fps / (animation.frame_count - 1) as f32 * weight)
        .sum()
}

impl Mdl {
    /// Cycles per second of `sequence`, so `seconds * rate` is the cycle to hand to [`crate::Pose::accumulate`].
    /// 0 for single-frame sequences and unknown indices. Port of `Studio_CPS`
    pub fn cycle_rate(&self, sequence: usize, parameters: &[f32]) -> f32 {
        let Some(sequence) = self.sequences.get(sequence) else {
            return 0.0;
        };
        let mut rate = grid_rate(self, sequence, parameters);

        // Only layers that blend in by a pose parameter over the whole cycle get a say, the rest keep the base rate
        for layer in &sequence.auto_layers {
            let pose_only = layer.start == 0.0 && layer.end == 0.0 && layer.flags.contains(AutoLayerFlags::POSE);
            if layer.flags.contains(AutoLayerFlags::LOCAL) || !pose_only {
                continue;
            }

            let Some(value) = layer
                .parameter
                .and_then(|index| parameter_value(self, index, parameters))
            else {
                continue;
            };

            let mut s = clamp01((value - layer.peak) / (layer.tail - layer.peak));
            if layer.flags.contains(AutoLayerFlags::SPLINE) {
                s = simple_spline(s);
            }
            let weight = sequence.bone_weight(0) * s;
            if weight == 0.0 {
                continue;
            }

            let Some(local) = self.sequences.get(layer.sequence) else {
                continue;
            };

            let local_rate = grid_rate(self, local, parameters);
            if local_rate != 0.0 {
                rate += (local_rate - rate) * weight;
            }
        }
        
        rate
    }
}

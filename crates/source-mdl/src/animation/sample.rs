//! One animation at one cycle, `CalcAnimation` in bone_decode.cpp

use super::math;
use super::pose::BoneTransform;
use super::{Animation, AnimationFlags, AnimationSection, PositionTrack, RotationTrack, Sequence};
use crate::{Mdl, Quat, Vec3};

/// Writes `animation` at `cycle` into `out` for every bone `sequence` gives a weight.
/// Missing or broken data leaves those bones at rest, as the engine does when a block is not loaded
pub(super) fn calc_animation(mdl: &Mdl, sequence: &Sequence, animation: usize, cycle: f32, out: &mut [BoneTransform]) {
    let Some(animation) = mdl.animations.get(animation) else {
        return;
    };
    
    let delta = animation.flags.contains(AnimationFlags::DELTA);

    for (bone, (rest, slot)) in mdl.bones.iter().zip(out.iter_mut()).enumerate() {
        if sequence.bone_weight(bone) > 0.0 {
            *slot = if delta { BoneTransform::IDENTITY } else { BoneTransform::rest(rest) };
        }
    }

    let last = animation.frame_count.saturating_sub(1);
    let frame = cycle * last as f32;
    let index = (frame as usize).min(last);
    let s = frame - index as f32;

    let (section, local) = locate(animation, index);
    let Some(AnimationSection::Tracks(tracks)) = animation.sections.get(section) else {
        return;
    };

    for track in tracks {
        if sequence.bone_weight(track.bone) <= 0.0 {
            continue;
        }
        let Some(slot) = out.get_mut(track.bone) else {
            continue;
        };
        if let Some(rotation) = rotation(&track.rotation, local, s) {
            slot.rotation = rotation;
        }
        if let Some(position) = position(&track.position, local, s) {
            slot.position = position;
        }
    }
}

/// Section and frame inside it, `mstudioanimdesc_t::pAnim`
fn locate(animation: &Animation, frame: usize) -> (usize, usize) {
    let size = animation.section_frames;
    if size == 0 {
        return (0, frame);
    }
    // The last frame of a long animation lives alone in one extra section past the regular ones
    if animation.frame_count > size && frame + 1 == animation.frame_count {
        return (animation.frame_count / size + 1, 0);
    }
    (frame / size, frame % size)
}

fn rotation(track: &RotationTrack, frame: usize, s: f32) -> Option<Quat> {
    match track {
        RotationTrack::Rest => None,
        RotationTrack::Constant(quat) => Some(*quat),
        RotationTrack::Rle { streams, scale, base } => {
            let angles = |frame: usize| [0, 1, 2].map(|axis| base[axis] + streams[axis].at(frame) * scale[axis]);
            let first = angles(frame);
            // Blending euler angles straight would be wrong, both ends go to quaternions first like CalcBoneQuaternion does
            if s > 0.001 {
                let second = angles(frame + 1);
                if first != second {
                    return Some(math::blend(math::euler_to_quat(first), math::euler_to_quat(second), s));
                }
            }
            Some(math::euler_to_quat(first))
        }
        RotationTrack::Frames(frames) => {
            let first = *frames.get(frame).or(frames.last())?;
            match frames.get(frame + 1) {
                Some(&second) if s > 0.0 => Some(math::blend(first, second, s)),
                _ => Some(first),
            }
        }
    }
}

fn position(track: &PositionTrack, frame: usize, s: f32) -> Option<Vec3> {
    match track {
        PositionTrack::Rest => None,
        PositionTrack::Constant(position) => Some(*position),
        PositionTrack::Rle { streams, scale, base } => {
            let value = |axis: usize| {
                let first = streams[axis].at(frame);
                let value = if s > 0.001 { first * (1.0 - s) + streams[axis].at(frame + 1) * s } else { first };
                base[axis] + value * scale[axis]
            };
            Some([value(0), value(1), value(2)])
        }
        PositionTrack::Frames(frames) => {
            let first = *frames.get(frame).or(frames.last())?;
            match frames.get(frame + 1) {
                Some(&second) if s > 0.0 => Some(math::lerp(first, second, s)),
                _ => Some(first),
            }
        }
    }
}

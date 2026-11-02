use super::decode::decode_section;
use super::{
    Animation, AnimationFlags, AnimationSection, AutoLayer, AutoLayerFlags, BlendAxis, PoseParameter, Sequence,
};
use crate::cursor::{Reader, f32_at, i16_at, i32_at};
use crate::mdl::Bone;
use crate::{Error, FileKind, Mdl, Result};

const ANIMATION_SIZE: usize = 100;      // mstudioanimdesc_t
const SEQUENCE_SIZE: usize = 212;       // mstudioseqdesc_t
const POSE_PARAMETER_SIZE: usize = 20;  // mstudioposeparamdesc_t

const ANI_SIGNATURE: u32 = u32::from_le_bytes(*b"IDAG");

pub(crate) fn parse_animations(
    r: Reader<'_>,
    (count, offset): (i32, i32),
    bones: &[Bone],
    blocks: &[usize],
) -> Result<Vec<Animation>> {
    r.array(0, offset, count, ANIMATION_SIZE, "animations")?
        .map(|at| parse_animation(r, at, bones, blocks))
        .collect()
}

fn parse_animation(r: Reader<'_>, at: usize, bones: &[Bone], blocks: &[usize]) -> Result<Animation> {
    let mut c = r.at(at, "animations")?;
    c.skip(4)?; // baseptr

    let name = c.read_i32()?;
    let fps = c.read_f32()?;
    let flags = AnimationFlags::from_bits_retain(c.read_u32()?);

    let frame_count = r.nonnegative(c.read_i32()?, "animation frame count")?;
    c.skip(32)?; // nummovements, movementindex, ikrulezeroframeindex, unused1[5]

    let block = c.read_i32()?;
    let index = c.read_i32()?;
    c.skip(20)?; // numikrules, ikruleindex, animblockikruleindex, numlocalhierarchy, localhierarchyindex

    let section_index = c.read_i32()?;
    let section_frames = usize::try_from(c.read_i32()?).unwrap_or(0);

    let mut animation = Animation {
        name: r.string(at, name, "animations")?,
        fps,
        flags,
        frame_count,
        section_frames,
        sections: Vec::new(),
    };

    let frame_anim = flags.contains(AnimationFlags::FRAME_ANIM);
    if section_frames == 0 {
        let frames = animation.section_length(0);
        animation.sections = vec![section(r, at, block, index, frames, bones, blocks, frame_anim)];
        return Ok(animation);
    }

    let count = frame_count / section_frames + 2;
    animation.sections = match r.records::<8>(at, section_index, count, "animation sections") {
        Ok(entries) => entries
            .enumerate()
            .map(|(n, entry)| {
                let frames = animation.section_length(n);
                section(r, at, i32_at(entry, 0), i32_at(entry, 4), frames, bones, blocks, frame_anim)
            })
            .collect(),
        Err(_) => vec![AnimationSection::Unsupported("animation section table outside the file".to_string())],
    };
    Ok(animation)
}

impl Animation {
    /// Frames stored in section `n`, the overlap frame for interpolation included
    pub(crate) fn section_length(&self, n: usize) -> usize {
        let last = self.frame_count.saturating_sub(1);
        if self.section_frames == 0 {
            return last + 1;
        }
        let start = (n * self.section_frames).min(last);
        let end = ((n + 1) * self.section_frames).min(last);
        end - start + 1
    }
}

/// One `(animblock, animindex)` pair, from the animdesc itself or from its section table
#[allow(clippy::too_many_arguments)]
fn section(
    r: Reader<'_>,
    animation: usize,
    block: i32,
    index: i32,
    frames: usize,
    bones: &[Bone],
    blocks: &[usize],
    frame_anim: bool,
) -> AnimationSection {
    match block {
        // studio.cpp says "model needs to be recompiled" and plays nothing
        -1 => AnimationSection::Unsupported("animation block -1, the model needs a recompile".to_string()),
        0 if index == 0 => AnimationSection::Tracks(Vec::new()),
        0 => match r
            .offset(animation, index, "animation data")
            .and_then(|start| decode_section(r, start, frames, bones, frame_anim))
        {
            Ok(tracks) => AnimationSection::Tracks(tracks),
            Err(_) => AnimationSection::Unsupported("malformed animation data".to_string()),
        },
        block => {
            let start = usize::try_from(block)
                .ok()
                .and_then(|block| blocks.get(block))
                .and_then(|&start| start.checked_add_signed(index as isize));
            match start {
                Some(start) => AnimationSection::External(start),
                None => AnimationSection::Unsupported("animation block outside the block table".to_string()),
            }
        }
    }
}

impl Mdl {
    /// Decodes the animation sections stored in the external `.ani` named by [`Mdl::animation_file`].
    /// A section that fails to decode becomes [`AnimationSection::Unsupported`], only a file that is not an `.ani` at all is an error
    pub fn load_animation_blocks(&mut self, ani: &[u8]) -> Result<()> {
        let r = Reader::new(ani, FileKind::Ani);
        let signature = r.at(0, "header")?.read_u32()?;
        if signature != ANI_SIGNATURE {
            return Err(Error::InvalidSignature { file: FileKind::Ani, expected: ANI_SIGNATURE, actual: signature });
        }

        for animation in &mut self.animations {
            let frame_anim = animation.flags.contains(AnimationFlags::FRAME_ANIM);
            for n in 0..animation.sections.len() {
                let AnimationSection::External(start) = animation.sections[n] else {
                    continue;
                };
                let frames = animation.section_length(n);
                animation.sections[n] = match decode_section(r, start, frames, &self.bones, frame_anim) {
                    Ok(tracks) => AnimationSection::Tracks(tracks),
                    Err(_) => AnimationSection::Unsupported("malformed animation data in the .ani".to_string()),
                };
            }
        }
        Ok(())
    }
}

pub(crate) fn parse_pose_parameters(r: Reader<'_>, (count, offset): (i32, i32)) -> Result<Vec<PoseParameter>> {
    r.array(0, offset, count, POSE_PARAMETER_SIZE, "pose parameters")?
        .map(|at| {
            let mut c = r.at(at, "pose parameters")?;
            let name = c.read_i32()?;
            c.skip(4)?; // flags, "????" says studio.h
            Ok(PoseParameter {
                name: r.string(at, name, "pose parameters")?,
                start: c.read_f32()?,
                end: c.read_f32()?,
                loop_range: c.read_f32()?,
            })
        })
        .collect()
}

/// Counts the sequence fields point into
#[derive(Clone, Copy)]
pub(crate) struct SequenceContext {
    pub(crate) animations: usize,
    pub(crate) bones: usize,
    pub(crate) pose_parameters: usize,
}

pub(crate) fn parse_sequences(
    r: Reader<'_>,
    (count, offset): (i32, i32),
    context: SequenceContext,
) -> Result<Vec<Sequence>> {
    let records = r.array(0, offset, count, SEQUENCE_SIZE, "sequences")?;
    let sequence_count = records.len();
    records
        .map(|at| parse_sequence(r, at, context, sequence_count))
        .collect()
}

fn parse_sequence(r: Reader<'_>, at: usize, context: SequenceContext, sequence_count: usize) -> Result<Sequence> {
    let mut c = r.at(at, "sequences")?;
    c.skip(4)?; // baseptr

    let name = c.read_i32()?;
    c.skip(4)?; // szactivitynameindex

    let flags = AnimationFlags::from_bits_retain(c.read_u32()?);
    c.skip(44)?; // activity, actweight, numevents, eventindex, bbmin, bbmax, numblends

    let blend_offset = c.read_i32()?;
    c.skip(4)?; // movementindex

    let blend_size = [
        r.nonnegative(c.read_i32()?, "sequence blend width")?,
        r.nonnegative(c.read_i32()?, "sequence blend height")?,
    ];
    let parameters = [c.read_i32()?, c.read_i32()?];
    let starts = [c.read_f32()?, c.read_f32()?];
    let ends = [c.read_f32()?, c.read_f32()?];
    c.skip(48)?; // paramparent, fadeintime, fadeouttime, localentrynode, localexitnode, nodeflags, entryphase, exitphase, lastframe, nextseq, pose, numikrules

    let layer_count = c.read_i32()?;
    let layer_offset = c.read_i32()?;
    let weight_offset = c.read_i32()?;
    let key_offset = c.read_i32()?;
    c.skip(16)?; // numiklocks, iklockindex, keyvalueindex, keyvaluesize
    let cycle_parameter = c.read_i32()?;

    // The engine only ever looks at groupsize[0] * groupsize[1] entries (mstudioseqdesc_t::anim), numblends is just along for the ride
    let grid = blend_size[0].saturating_mul(blend_size[1]);
    let animations = r
        .records::<2>(at, blend_offset, grid, "sequence blend table")?
        // smokestack.mdl points a blend entry past the animation count, pLocalAnimdesc quietly plays animation 0 instead
        .map(|entry| index_or_zero(i16_at(entry, 0), context.animations))
        .collect();

    let pose_parameter = |value: i32| usize::try_from(value).ok().filter(|&index| index < context.pose_parameters);
    let blend_axes = [0, 1].map(|axis| {
        Some(BlendAxis {
            parameter: pose_parameter(parameters[axis])?,
            start: starts[axis],
            end: ends[axis],
            keys: if key_offset == 0 {
                Vec::new()
            } else {
                // Keys of the second axis start after groupsize[0] floats, poseKey(iParam, iAnim) in studio.h
                let skip = if axis == 0 { 0 } else { blend_size[0] * 4 };
                floats(r, at, key_offset.saturating_add(skip as i32), blend_size[axis], "sequence pose keys")
                    .unwrap_or_default()
            },
        })
    });

    let bone_weights = match weight_offset {
        0 => vec![1.0; context.bones],
        offset => floats(r, at, offset, context.bones, "sequence bone weights").unwrap_or_else(|_| vec![1.0; context.bones]),
    };

    let auto_layers = usize::try_from(layer_count)
        .ok()
        .and_then(|count| r.records::<24>(at, layer_offset, count, "sequence auto layers").ok())
        .map(|records| {
            records
                .filter_map(|record| {
                    let sequence = usize::try_from(i16_at(record, 0))
                        .ok()
                        .filter(|&index| index < sequence_count)?;
                    Some(AutoLayer {
                        sequence,
                        parameter: pose_parameter(i32::from(i16_at(record, 2))),
                        flags: AutoLayerFlags::from_bits_retain(i32_at(record, 4) as u32),
                        start: f32_at(record, 8),
                        peak: f32_at(record, 12),
                        tail: f32_at(record, 16),
                        end: f32_at(record, 20),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(Sequence {
        name: r.string(at, name, "sequences")?,
        flags,
        animations,
        blend_size,
        blend_axes,
        bone_weights,
        auto_layers,
        cycle_parameter: if flags.contains(AnimationFlags::CYCLE_POSE) { pose_parameter(cycle_parameter) } else { None },
    })
}

fn floats(r: Reader<'_>, base: usize, relative: i32, count: usize, context: &'static str) -> Result<Vec<f32>> {
    Ok(r.records::<4>(base, relative, count, context)?
        .map(|value| f32_at(value, 0))
        .collect())
}

fn index_or_zero(value: i16, count: usize) -> usize {
    usize::try_from(value)
        .ok()
        .filter(|&index| index < count)
        .unwrap_or(0)
}

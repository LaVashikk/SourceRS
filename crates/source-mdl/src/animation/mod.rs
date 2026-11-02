//! Sequences, the animations they blend, and bone poses built from them
//!
//! A sequence picks animations from a blend grid driven by pose parameters and can pull in auto layers.
//! An animation stores per-bone tracks, cut into sections when it is long, either inside the MDL or in the external `.ani`.
//! [`Pose`] samples all of it the way the engine's `AccumulatePose` does

mod blend;
mod decode;
mod include;
mod math;
mod parse;
mod pose;
mod sample;

pub(crate) use parse::{SequenceContext, parse_animations, parse_pose_parameters, parse_sequences};
pub use pose::{BoneTransform, Pose};

use bitflags::bitflags;

use crate::{Quat, Vec3};

bitflags! {
    /// `STUDIO_*` flags, shared by sequences and animations
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct AnimationFlags: u32 {
        const LOOPING = 0x0001;
        const SNAP = 0x0002;
        /// Adds onto the pose under it instead of replacing it
        const DELTA = 0x0004;
        const AUTOPLAY = 0x0008;
        /// Delta applied after the base rotation rather than before it
        const POST = 0x0010;
        const ALL_ZEROS = 0x0020;
        /// Stored frame by frame (`mstudio_frame_anim_t`) instead of as RLE tracks
        const FRAME_ANIM = 0x0040;
        /// The cycle comes from a pose parameter
        const CYCLE_POSE = 0x0080;
        const REALTIME = 0x0100;
        const LOCAL = 0x0200;
        const HIDDEN = 0x0400;
        /// Forward declaration, replaced by a sequence with the same name from an included model
        const OVERRIDE = 0x0800;
        const WORLD = 0x4000;
        const NO_FORCE_LOOP = 0x8000;
        const WORLD_AND_RELATIVE = 0x20000;
        const ROOT_TRANSFORM = 0x40000;
    }
}

bitflags! {
    /// `STUDIO_AL_*` flags of an auto layer
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
    pub struct AutoLayerFlags: u32 {
        const POST = 0x0010;
        /// Ramp in and out along a spline instead of linearly
        const SPLINE = 0x0040;
        const XFADE = 0x0080;
        /// Ignores the weight of the parent sequence
        const NO_BLEND = 0x0200;
        /// Applied to the parent sequence before it is blended in
        const LOCAL = 0x1000;
        /// Weighted by a pose parameter instead of the parent cycle
        const POSE = 0x4000;
    }
}

/// A named entry in the sequence table
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Sequence {
    pub name: String,
    pub flags: AnimationFlags,
    /// Indices into [`crate::Mdl::animations`], `blend_size[1]` rows of `blend_size[0]`
    pub animations: Vec<usize>,
    pub blend_size: [usize; 2],
    /// Pose parameter driving each axis of the blend grid, `None` keeps that axis on its first column or row
    pub blend_axes: [Option<BlendAxis>; 2],
    /// One weight per bone; a bone with weight 0 keeps whatever pose is under this sequence
    pub bone_weights: Vec<f32>,
    pub auto_layers: Vec<AutoLayer>,
    /// Pose parameter that drives the cycle when [`AnimationFlags::CYCLE_POSE`] is set
    pub cycle_parameter: Option<usize>,
}

impl Sequence {
    pub(crate) fn bone_weight(&self, bone: usize) -> f32 {
        self.bone_weights.get(bone).copied().unwrap_or(1.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BlendAxis {
    /// Index into [`crate::Mdl::pose_parameters`]
    pub parameter: usize,
    /// Parameter values at the first and the last column or row, used when `keys` is empty
    pub start: f32,
    pub end: f32,
    /// Parameter value at every column or row, for grids that are not evenly spaced
    pub keys: Vec<f32>,
}

/// Another sequence the engine plays on top of this one
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AutoLayer {
    /// Index into [`crate::Mdl::sequences`]
    pub sequence: usize,
    /// Pose parameter for [`AutoLayerFlags::POSE`]
    pub parameter: Option<usize>,
    pub flags: AutoLayerFlags,
    /// Ramp of the layer weight: up from `start` to `peak`, full until `tail`, down to `end`
    pub start: f32,
    pub peak: f32,
    pub tail: f32,
    pub end: f32,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PoseParameter {
    pub name: String,
    pub start: f32,
    pub end: f32,
    /// Range the value wraps around in, 0 when it does not wrap (360 for a full turn)
    pub loop_range: f32,
}

impl PoseParameter {
    /// Zero when the range covers it, the middle of the range otherwise. Same as `Studio_CalcDefaultPoseParameters`
    pub fn default_value(&self) -> f32 {
        if self.start < 0.0 && self.end > 0.0 { 0.0 } else { (self.start + self.end) * 0.5 }
    }
}

/// What every bone does over `frame_count` frames
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Animation {
    pub name: String,
    pub fps: f32,
    pub flags: AnimationFlags,
    pub frame_count: usize,
    /// Frames per section, 0 when the whole animation is one section
    pub section_frames: usize,
    /// `frame_count / section_frames + 2` sections when sectioned, one otherwise.
    /// Section `n` covers frames `n * section_frames` through `(n + 1) * section_frames`, the last frame of the animation sits alone in the final section
    pub sections: Vec<AnimationSection>,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AnimationSection {
    /// Tracks for the bones this section moves, the rest stay in their rest pose
    Tracks(Vec<BoneTrack>),
    /// Byte offset into the external `.ani`, decoded by [`crate::Mdl::load_animation_blocks`]
    External(usize),
    /// Why the data could not be read; bones stay in their rest pose, like the engine does with a missing block
    Unsupported(String), // todo: bruh, why string now enum? its kinda cringe 
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BoneTrack {
    pub bone: usize,
    pub rotation: RotationTrack,
    pub position: PositionTrack,
}

/// `Rest` keeps the bone's rest rotation, or no rotation at all on a delta animation
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum RotationTrack {
    Rest,
    Constant(Quat),
    /// Euler radians per axis: `base + stream * scale`, with the scale and base of the model that stored it
    Rle { streams: [ValueStream; 3], scale: Vec3, base: Vec3 },
    /// One rotation per frame of the section
    Frames(Vec<Quat>),
}

/// `Rest` keeps the bone's rest position, or no offset at all on a delta animation
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PositionTrack {
    Rest,
    Constant(Vec3),
    /// Units per axis: `base + stream * scale`, with the scale and base of the model that stored it
    Rle { streams: [ValueStream; 3], scale: Vec3, base: Vec3 },
    /// One position per frame of the section
    Frames(Vec<Vec3>),
}

/// Run-length encoded values, one axis of one bone
///
/// The stream is a chain of blocks.
/// A block starts with a `(valid, total)` byte pair: `valid` explicit values follow and cover `total` frames, the last value repeating to fill the gap.
/// Blocks continue until the animation's frames are covered
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ValueStream {
    pub words: Vec<i16>,
}

impl ValueStream {
    /// The value at `frame`, before the scale is applied
    pub fn at(&self, frame: usize) -> f32 {
        let mut remaining = frame;
        let mut cursor = 0usize;

        while let Some(&header) = self.words.get(cursor) {
            let valid = usize::from(header.to_le_bytes()[0]);
            let total = usize::from(header.to_le_bytes()[1]);
            if total == 0 {
                break;
            }

            if remaining < total {
                // Out of explicit values: the last one just keeps repeating till the block ends
                // With valid == 0 that "last value" is the header word itself, ExtractAnimValue reads it all the same
                let index = if remaining < valid { cursor + 1 + remaining } else { cursor + valid };
                return self.words.get(index).copied().unwrap_or(0).into();
            }

            remaining -= total;
            cursor += valid + 1;
        }
        0.0
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
}

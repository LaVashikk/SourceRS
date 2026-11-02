//! Bytes of one animation section into bone tracks, the same code for the MDL and the `.ani`

use super::{BoneTrack, PositionTrack, RotationTrack, ValueStream};
use crate::cursor::{Reader, u16_at, vec3_at};
use crate::mdl::Bone;
use crate::{Quat, Result, Vec3};

// mstudio_rle_anim_t flags
const RAW_POSITION: u8 = 0x01;
const RAW_ROTATION: u8 = 0x02;
const ANIMATED_POSITION: u8 = 0x04;
const ANIMATED_ROTATION: u8 = 0x08;
const DELTA: u8 = 0x10;
const RAW_ROTATION_64: u8 = 0x20;

// mstudio_frame_anim_t flags, one byte per bone
const CONST_POSITION: u8 = 0x01;        // Vector48
const CONST_ROTATION: u8 = 0x02;        // Quaternion48
const FRAME_POSITION: u8 = 0x04;        // Vector48
const FRAME_ROTATION: u8 = 0x08;        // Quaternion48
const FRAME_POSITION_FULL: u8 = 0x10;   // Vector
const CONST_POSITION_FULL: u8 = 0x20;   // Vector
const CONST_ROTATION_48S: u8 = 0x40;    // Quaternion48S
const FRAME_ROTATION_48S: u8 = 0x80;    // Quaternion48S

const TRACK_HEADER_SIZE: usize = 4;
const VALUE_POINTER_SIZE: usize = 6;
const QUAT48_SIZE: usize = 6;
const QUAT64_SIZE: usize = 8;
const FRAME_HEADER_SIZE: usize = 24;

/// Tracks of the section at `at`, which covers `frames` frames.
/// `bones` are the bones of the model that stored the data: RLE values get their scale and base baked in from those
pub(crate) fn decode_section(
    r: Reader<'_>,
    at: usize,
    frames: usize,
    bones: &[Bone],
    frame_anim: bool,
) -> Result<Vec<BoneTrack>> {
    if frame_anim { decode_frames(r, at, frames, bones.len()) } else { decode_rle(r, at, frames, bones) }
}

fn decode_rle(r: Reader<'_>, at: usize, frames: usize, bones: &[Bone]) -> Result<Vec<BoneTrack>> {
    let mut position = at;
    let mut tracks = Vec::new();

    // Tracks are a linked list of relative `next` offsets, 0 ends it
    // One track per bone max, otherwise a corrupt `next` loops us forever
    for _ in 0..bones.len() {
        let mut c = r.at(position, "animation tracks")?;
        let bone = usize::from(c.read_u8()?);
        let flags = c.read_u8()?;
        let next = c.read_i16()?;

        // studiomdl's homemade "end of list" for models collapsed to a single bone is 0xff
        // Any other bone past the skeleton stalls the engine's walk the same way, so nothing after it ever plays
        let Some(rest) = bones.get(bone) else {
            break;
        };

        let data = position + TRACK_HEADER_SIZE;
        tracks.push(BoneTrack {
            bone,
            rotation: rle_rotation(r, data, flags, frames, rest)?,
            position: rle_position(r, data, flags, frames, rest)?,
        });

        if next == 0 {
            break;
        }

        position = r.offset(position, i32::from(next), "animation track chain")?;
    }

    Ok(tracks)
}

fn rle_rotation(r: Reader<'_>, data: usize, flags: u8, frames: usize, bone: &Bone) -> Result<RotationTrack> {
    if flags & RAW_ROTATION != 0 {
        let mut c = r.at(data, "animation tracks")?;
        return Ok(RotationTrack::Constant(quat48([c.read_u16()?, c.read_u16()?, c.read_u16()?])));
    }

    if flags & RAW_ROTATION_64 != 0 {
        let mut c = r.at(data, "animation tracks")?;
        let low = c.read_u32()?;
        let high = c.read_u32()?;
        return Ok(RotationTrack::Constant(quat64(u64::from(low) | (u64::from(high) << 32))));
    }

    if flags & ANIMATED_ROTATION != 0 {
        // Careful: only animated values are deltas, a constant quaternion is absolute even on a delta track
        let base = if flags & DELTA != 0 { [0.0; 3] } else { bone.rotation_euler };
        return Ok(RotationTrack::Rle {
            streams: read_streams(r, data, frames)?,
            scale: bone.rotation_scale,
            base,
        });
    }

    Ok(RotationTrack::Rest)
}

fn rle_position(r: Reader<'_>, data: usize, flags: u8, frames: usize, bone: &Bone) -> Result<PositionTrack> {
    if flags & RAW_POSITION != 0 {
        // Vector48 sits right after the constant rotation, if there is one
        let offset = data
            + usize::from(flags & RAW_ROTATION != 0) * QUAT48_SIZE
            + usize::from(flags & RAW_ROTATION_64 != 0) * QUAT64_SIZE;
        let mut c = r.at(offset, "animation tracks")?;
        return Ok(PositionTrack::Constant([f16(c.read_u16()?), f16(c.read_u16()?), f16(c.read_u16()?)]));
    }

    if flags & ANIMATED_POSITION != 0 {
        // Both animated: the rotation's value pointers come first, position ones after them
        let offset = data + usize::from(flags & ANIMATED_ROTATION != 0) * VALUE_POINTER_SIZE;
        let base = if flags & DELTA != 0 { [0.0; 3] } else { bone.position };
        return Ok(PositionTrack::Rle {
            streams: read_streams(r, offset, frames)?,
            scale: bone.position_scale,
            base,
        });
    }

    Ok(PositionTrack::Rest)
}

/// Three `mstudioanimvalue_t` streams, addressed by offsets relative to the pointer block
fn read_streams(r: Reader<'_>, base: usize, frames: usize) -> Result<[ValueStream; 3]> {
    let mut c = r.at(base, "animation values")?;
    let offsets = [c.read_i16()?, c.read_i16()?, c.read_i16()?];

    let mut streams = [ValueStream::default(), ValueStream::default(), ValueStream::default()];
    for (axis, relative) in offsets.into_iter().enumerate() {
        if relative <= 0 {
            continue;
        }

        let start = r.offset(base, i32::from(relative), "animation values")?;
        streams[axis] = read_stream(r, start, frames)?;
    }

    Ok(streams)
}

fn read_stream(r: Reader<'_>, start: usize, frames: usize) -> Result<ValueStream> {
    let mut c = r.at(start, "animation values")?;
    let mut words = Vec::new();
    let mut covered = 0usize;

    while covered < frames {
        let header = c.read_i16()?;
        let valid = usize::from(header.to_le_bytes()[0]);
        let total = usize::from(header.to_le_bytes()[1]);
        if total == 0 {
            return Err(r.invalid(
                "animation value block",
                header,
                "a block has to cover at least one frame",
            ));
        }

        words.push(header);
        for _ in 0..valid {
            words.push(c.read_i16()?);
        }
        covered += total;
    }

    Ok(ValueStream { words })
}

/// `mstudio_frame_anim_t`: a flag byte per bone, the constants of every bone,
/// then `frames` records of `framelength` bytes holding what changes per frame
fn decode_frames(r: Reader<'_>, at: usize, frames: usize, bone_count: usize) -> Result<Vec<BoneTrack>> {
    let mut c = r.at(at, "frame animation")?;
    let constants = r.offset(at, c.read_i32()?, "frame animation constants")?;
    let frame_data = r.offset(at, c.read_i32()?, "frame animation data")?;
    let frame_length = r.nonnegative(c.read_i32()?, "frame animation length")?;

    let flags = r.bytes(at + FRAME_HEADER_SIZE, bone_count, "frame animation flags")?;
    let total = frames
        .checked_mul(frame_length)
        .ok_or_else(|| r.invalid("frame animation length", frame_length as i64, "too long for the file"))?;
    let data = r.bytes(frame_data, total, "frame animation data")?;
    let mut constant = r.at(constants, "frame animation constants")?;

    // Byte offset of the current bone inside one frame record
    let mut slot = 0usize;
    let mut take = |size: usize| {
        let at = slot;
        slot += size;
        if slot > frame_length {
            return Err(r.invalid("frame animation length", frame_length as i64, "smaller than the animated bones need"));
        }
        Ok(at)
    };

    let per_frame = |at: usize| (0..frames).map(move |frame| &data[frame * frame_length + at..]);

    let mut tracks = Vec::new();
    for (bone, &flags) in flags.iter().enumerate() {
        // Same if/else order as ExtractSingleFrame, so the slots line up even when a compiler set two bits
        let rotation = if flags & FRAME_ROTATION != 0 {
            let at = take(QUAT48_SIZE)?;
            RotationTrack::Frames(per_frame(at).map(|bytes| quat48(u16x3(bytes))).collect())
        } else if flags & FRAME_ROTATION_48S != 0 {
            let at = take(QUAT48_SIZE)?;
            RotationTrack::Frames(per_frame(at).map(|bytes| quat48s(u16x3(bytes))).collect())
        } else if flags & CONST_ROTATION != 0 {
            RotationTrack::Constant(quat48([constant.read_u16()?, constant.read_u16()?, constant.read_u16()?]))
        } else if flags & CONST_ROTATION_48S != 0 {
            RotationTrack::Constant(quat48s([constant.read_u16()?, constant.read_u16()?, constant.read_u16()?]))
        } else {
            RotationTrack::Rest
        };

        let position = if flags & FRAME_POSITION != 0 {
            let at = take(6)?;
            PositionTrack::Frames(per_frame(at).map(|bytes| vector48(u16x3(bytes))).collect())
        } else if flags & CONST_POSITION != 0 {
            PositionTrack::Constant(vector48([constant.read_u16()?, constant.read_u16()?, constant.read_u16()?]))
        } else if flags & FRAME_POSITION_FULL != 0 {
            let at = take(12)?;
            PositionTrack::Frames(per_frame(at).map(|bytes| vec3_at(bytes, 0)).collect())
        } else if flags & CONST_POSITION_FULL != 0 {
            PositionTrack::Constant(constant.read_vec3()?)
        } else {
            PositionTrack::Rest
        };

        if rotation != RotationTrack::Rest || position != PositionTrack::Rest {
            tracks.push(BoneTrack { bone, rotation, position });
        }
    }
    Ok(tracks)
}

fn u16x3(bytes: &[u8]) -> [u16; 3] {
    [u16_at(bytes, 0), u16_at(bytes, 2), u16_at(bytes, 4)]
}

/// 16 bits per axis, `w` rebuilt from the norm and the sign bit packed into `z`
fn quat48(raw: [u16; 3]) -> Quat {
    let x = (f32::from(raw[0]) - 32768.0) / 32768.0;
    let y = (f32::from(raw[1]) - 32768.0) / 32768.0;
    let z = (f32::from(raw[2] & 0x7fff) - 16384.0) / 16384.0;
    let w = (1.0 - x * x - y * y - z * z).max(0.0).sqrt();
    let w = if raw[2] & 0x8000 != 0 { -w } else { w };
    [x, y, z, w]
}

/// "Smallest three": 15 bits for three components, the largest one rebuilt from the norm.
/// The top bits of the first two words say where the stored three start, the third one is the sign of the rebuilt one
fn quat48s(raw: [u16; 3]) -> Quat {
    let first = usize::from(raw[0] >> 15) * 2 + usize::from(raw[1] >> 15);
    // 23168 so that 2 * sqrt(0.5) still fits in 15 bits, see SCALE48S in compressed_vector.h
    let value = |bits: u16| (f32::from(bits & 0x7fff) - 16384.0) * (1.0 / 23168.0);
    let (a, b, c) = (value(raw[0]), value(raw[1]), value(raw[2]));

    let mut q = [0.0; 4];

    q[first] = a;
    q[(first + 1) % 4] = b;
    q[(first + 2) % 4] = c;

    let d = (1.0 - a * a - b * b - c * c).max(0.0).sqrt();
    q[(first + 3) % 4] = if raw[2] & 0x8000 != 0 { -d } else { d };
    q
}

/// 21 bits per axis and one sign bit for `w`
fn quat64(raw: u64) -> Quat {
    // 1048576.5, not .0: that's what Quaternion64 in compressed_vector.h multiplies by the inverse of, don't ask
    let axis = |shift: u32| (((raw >> shift) & 0x1f_ffff) as i32 - 1_048_576) as f32 * (1.0 / 1_048_576.5);
    let (x, y, z) = (axis(0), axis(21), axis(42));
    let w = (1.0 - x * x - y * y - z * z).max(0.0).sqrt();
    let w = if raw >> 63 != 0 { -w } else { w };
    [x, y, z, w]
}

fn vector48(raw: [u16; 3]) -> Vec3 {
    [f16(raw[0]), f16(raw[1]), f16(raw[2])]
}

/// Source's `float16`, used for `Vector48`: IEEE half, except infinity reads as ±65504 and NaN as 0
fn f16(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((bits >> 10) & 0x1f);
    let mantissa = f32::from(bits & 0x03ff);
    match exponent {
        0 => sign * mantissa * 2.0f32.powi(-24),
        // Convert16bitFloatTo32bits clamps instead of keeping inf/NaN, so a broken position stays finite -_-
        31 => {
            if mantissa == 0.0 {
                sign * 65504.0
            } else {
                0.0
            }
        }
        _ => sign * (1.0 + mantissa / 1024.0) * 2.0f32.powi(exponent - 15),
    }
}

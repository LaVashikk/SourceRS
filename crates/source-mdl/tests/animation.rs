mod common;

use common::{mdl_header, push_c_string, push_zeros, write_f32, write_i16, write_i32, write_section};
use source_mdl::animation::{AnimationFlags, AnimationSection};
use source_mdl::{Error, FileKind, Mdl, Pose};

const SEQUENCES: usize = 188;
const POSE_PARAMETERS: usize = 300;
const ANIMATION_FILE: usize = 348;
const ANIMATION_BLOCKS: usize = 352;

const REST_X: f32 = 10.0;

struct CountingAllocator;

thread_local! {
    static COUNTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ALLOCATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

unsafe impl std::alloc::GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        if COUNTING.with(std::cell::Cell::get) {
            ALLOCATIONS.with(|count| count.set(count.get() + 1));
        }
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

// --- MDL builder: two bones, `root` and `child` at (REST_X, 0, 0), plus whatever animations and sequences a test needs

#[derive(Clone)]
enum Data {
    /// RLE tracks: bone, flags and the bytes after the 4-byte track header
    Rle(Vec<(u8, u8, Vec<u8>)>),
    /// A complete `mstudio_frame_anim_t` block
    Frames(Vec<u8>),
}

#[derive(Clone)]
struct Section {
    external: bool,
    data: Data,
}

#[derive(Clone, Default)]
struct Anim {
    name: &'static str,
    flags: u32,
    frames: i32,
    section_frames: i32,
    sections: Vec<Section>,
}

#[derive(Clone)]
struct Seq {
    name: &'static str,
    flags: u32,
    grid: [i32; 2],
    animations: Vec<i16>,
    parameters: [i32; 2],
    starts: [f32; 2],
    ends: [f32; 2],
    keys: Vec<f32>,
    weights: Vec<f32>,
}

impl Seq {
    fn of(name: &'static str, animation: i16) -> Self {
        Self {
            name,
            flags: 0,
            grid: [1, 1],
            animations: vec![animation],
            parameters: [-1, -1],
            starts: [0.0; 2],
            ends: [1.0; 2],
            keys: Vec::new(),
            weights: Vec::new(),
        }
    }
}

struct Built {
    mdl: Vec<u8>,
    ani: Vec<u8>,
}

fn build(bone_names: [&str; 2], animations: &[Anim], sequences: &[Seq], parameters: &[(&str, f32, f32)]) -> Built {
    let mut b = vec![0u8; 408];
    b[0..4].copy_from_slice(b"IDST");
    write_i32(&mut b, 4, 48);

    let bones = push_zeros(&mut b, 2 * 216);
    write_section(&mut b, mdl_header::BONES, 2, bones);
    for (index, name) in bone_names.iter().enumerate() {
        let at = bones + index * 216;
        write_i32(&mut b, at + 4, index as i32 - 1);
        for slot in 0..6 {
            write_i32(&mut b, at + 8 + slot * 4, -1);
        }
        if index == 1 {
            write_f32(&mut b, at + 32, REST_X);
        }
        write_f32(&mut b, at + 56, 1.0); // quat w
        for axis in 0..3 {
            write_f32(&mut b, at + 72 + axis * 4, 1.0); // posscale
            write_f32(&mut b, at + 84 + axis * 4, 1.0); // rotscale
            write_f32(&mut b, at + 96 + axis * 20, 1.0); // poseToBone diagonal
        }
        write_f32(&mut b, at + 156, 1.0); // alignment w
        let name = push_c_string(&mut b, name.as_bytes());
        write_i32(&mut b, at, (name - at) as i32);
    }

    let mut ani = b"IDAG".to_vec();
    ani.extend_from_slice(&48i32.to_le_bytes());
    ani.resize(16, 0);
    let mut blocks = vec![(0i32, 0i32)];

    let records = push_zeros(&mut b, animations.len() * 100);
    write_section(&mut b, mdl_header::ANIMATIONS, animations.len() as i32, records);
    for (index, animation) in animations.iter().enumerate() {
        let at = records + index * 100;
        let name = push_c_string(&mut b, animation.name.as_bytes());
        write_i32(&mut b, at + 4, (name - at) as i32);
        write_f32(&mut b, at + 8, 30.0);
        write_i32(&mut b, at + 12, animation.flags as i32);
        write_i32(&mut b, at + 16, animation.frames);
        write_i32(&mut b, at + 84, animation.section_frames);

        let mut place = |b: &mut Vec<u8>, section: &Section| -> (i32, i32) {
            let bytes = section_bytes(&section.data);
            if section.external {
                let start = ani.len() as i32;
                ani.extend_from_slice(&bytes);
                blocks.push((start, ani.len() as i32));
                (blocks.len() as i32 - 1, 0)
            } else {
                let start = b.len();
                b.extend_from_slice(&bytes);
                (0, (start - at) as i32)
            }
        };

        if animation.section_frames == 0 {
            let (block, offset) = place(&mut b, &animation.sections[0]);
            write_i32(&mut b, at + 52, block);
            write_i32(&mut b, at + 56, offset);
        } else {
            let table = push_zeros(&mut b, animation.sections.len() * 8);
            write_i32(&mut b, at + 80, (table - at) as i32);
            for (n, section) in animation.sections.iter().enumerate() {
                let (block, offset) = place(&mut b, section);
                write_i32(&mut b, table + n * 8, block);
                write_i32(&mut b, table + n * 8 + 4, offset);
            }
        }
    }

    let records = push_zeros(&mut b, sequences.len() * 212);
    write_section(&mut b, SEQUENCES, sequences.len() as i32, records);
    for (index, sequence) in sequences.iter().enumerate() {
        let at = records + index * 212;
        let name = push_c_string(&mut b, sequence.name.as_bytes());
        write_i32(&mut b, at + 4, (name - at) as i32);
        write_i32(&mut b, at + 12, sequence.flags as i32);
        write_i32(&mut b, at + 56, sequence.animations.len() as i32);
        let table = b.len();
        for &animation in &sequence.animations {
            b.extend_from_slice(&animation.to_le_bytes());
        }
        write_i32(&mut b, at + 60, (table - at) as i32);
        for axis in 0..2 {
            write_i32(&mut b, at + 68 + axis * 4, sequence.grid[axis]);
            write_i32(&mut b, at + 76 + axis * 4, sequence.parameters[axis]);
            write_f32(&mut b, at + 84 + axis * 4, sequence.starts[axis]);
            write_f32(&mut b, at + 92 + axis * 4, sequence.ends[axis]);
        }
        if !sequence.weights.is_empty() {
            let weights = b.len();
            sequence.weights.iter().for_each(|weight| b.extend_from_slice(&weight.to_le_bytes()));
            write_i32(&mut b, at + 156, (weights - at) as i32);
        }
        if !sequence.keys.is_empty() {
            let keys = b.len();
            sequence.keys.iter().for_each(|key| b.extend_from_slice(&key.to_le_bytes()));
            write_i32(&mut b, at + 160, (keys - at) as i32);
        }
    }

    let records = push_zeros(&mut b, parameters.len() * 20);
    write_section(&mut b, POSE_PARAMETERS, parameters.len() as i32, records);
    for (index, (name, start, end)) in parameters.iter().enumerate() {
        let at = records + index * 20;
        let name = push_c_string(&mut b, name.as_bytes());
        write_i32(&mut b, at, (name - at) as i32);
        write_f32(&mut b, at + 8, *start);
        write_f32(&mut b, at + 12, *end);
    }

    if blocks.len() > 1 {
        let name = push_c_string(&mut b, b"models/test/anims.ani");
        write_i32(&mut b, ANIMATION_FILE, name as i32);
        let table = b.len();
        for (start, end) in &blocks {
            b.extend_from_slice(&start.to_le_bytes());
            b.extend_from_slice(&end.to_le_bytes());
        }
        write_section(&mut b, ANIMATION_BLOCKS, blocks.len() as i32, table);
    }

    let length = b.len() as i32;
    write_i32(&mut b, mdl_header::LENGTH, length);
    Built { mdl: b, ani }
}

fn section_bytes(data: &Data) -> Vec<u8> {
    match data {
        Data::Frames(bytes) => bytes.clone(),
        Data::Rle(tracks) => {
            let mut out = Vec::new();
            for (index, (bone, flags, body)) in tracks.iter().enumerate() {
                let next = if index + 1 == tracks.len() { 0 } else { 4 + body.len() as i16 };
                out.push(*bone);
                out.push(*flags);
                out.extend_from_slice(&next.to_le_bytes());
                out.extend_from_slice(body);
            }
            out
        }
    }
}

/// One `mstudioanim_valueptr_t` with a single stream on `axis`, then that stream as one block covering every value
fn value_pointer(axis: usize, values: &[i16]) -> Vec<u8> {
    let mut out = vec![0u8; 6];
    write_i16(&mut out, axis * 2, 6);
    out.push(values.len() as u8); // valid
    out.push(values.len() as u8); // total
    values.iter().for_each(|value| out.extend_from_slice(&value.to_le_bytes()));
    out
}

/// Animated X position of the child, `values` in units since posscale is 1
fn moving_child(values: &[i16], delta: bool) -> Data {
    let flags = 0x04 | if delta { 0x10 } else { 0 };
    Data::Rle(vec![(1, flags, value_pointer(0, values))])
}

fn frame_block(flags: &[u8], constants: &[u8], frames: &[Vec<u8>]) -> Vec<u8> {
    let align = |bytes: &mut Vec<u8>| bytes.resize(bytes.len().next_multiple_of(4), 0);
    let mut out = vec![0u8; 24];
    out.extend_from_slice(flags);
    align(&mut out);
    let constants_offset = out.len();
    out.extend_from_slice(constants);
    align(&mut out);
    let frame_offset = out.len();
    frames.iter().for_each(|frame| out.extend_from_slice(frame));
    write_i32(&mut out, 0, constants_offset as i32);
    write_i32(&mut out, 4, frame_offset as i32);
    write_i32(&mut out, 8, frames.first().map_or(0, Vec::len) as i32);
    out
}

fn f16(value: f32) -> u16 {
    if value == 0.0 {
        return 0;
    }
    let bits = value.to_bits();
    let sign = (bits >> 16) & 0x8000;
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    (sign | ((exponent as u32) << 10) | ((bits >> 13) & 0x3ff)) as u16
}

fn vector48(value: [f32; 3]) -> Vec<u8> {
    value.iter().flat_map(|&axis| f16(axis).to_le_bytes()).collect()
}

fn vector(value: [f32; 3]) -> Vec<u8> {
    value.iter().flat_map(|axis| axis.to_le_bytes()).collect()
}

/// 90 degrees about Z
const QUARTER_TURN: [f32; 4] = [0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2];

fn quat48(q: [f32; 4]) -> Vec<u8> {
    let x = (q[0] * 32768.0 + 32768.0) as u16;
    let y = (q[1] * 32768.0 + 32768.0) as u16;
    let z = (q[2] * 16384.0 + 16384.0) as u16 | if q[3] < 0.0 { 0x8000 } else { 0 };
    [x, y, z].iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// Stores x, y, z and rebuilds w, so `q[3]` has to be the largest component
fn quat48s(q: [f32; 4]) -> Vec<u8> {
    let encode = |value: f32| (value * 23168.0 + 16384.0).round() as u16;
    let words = [encode(q[0]), encode(q[1]), encode(q[2]) | if q[3] < 0.0 { 0x8000 } else { 0 }];
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-3)
}

fn same_rotation(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(&b).map(|(a, b)| a * b).sum::<f32>().abs() > 0.9999
}

fn rle_model(values: &[i16]) -> Mdl {
    let animation = Anim {
        name: "@move",
        frames: values.len() as i32,
        sections: vec![Section { external: false, data: moving_child(values, false) }],
        ..Default::default()
    };
    Mdl::from_bytes(&build(["root", "child"], &[animation], &[Seq::of("move", 0)], &[]).mdl).unwrap()
}

#[test]
fn rle_track_plays_and_interpolates_between_frames() {
    let mdl = rle_model(&[0, 10, 20]);

    let at = |cycle: f32| Pose::from_sequence(&mdl, 0, cycle, &[]).bones[1].position[0];
    assert_eq!(at(0.0), REST_X);
    assert_eq!(at(0.5), REST_X + 10.0);
    assert_eq!(at(1.0), REST_X + 20.0);
    assert!((at(0.25) - (REST_X + 5.0)).abs() < 1e-4);

    let pose = Pose::from_sequence(&mdl, 0, 0.5, &[]);
    assert_eq!(pose.bones[0], Pose::rest(&mdl).bones[0], "bone without a track stays at rest");
}

#[test]
fn non_looping_sequences_clamp_and_looping_ones_wrap() {
    let mut mdl = rle_model(&[0, 10, 20]);
    let at = |mdl: &Mdl, cycle: f32| Pose::from_sequence(mdl, 0, cycle, &[]).bones[1].position[0];
    assert_eq!(at(&mdl, 1.5), REST_X + 20.0);
    assert_eq!(at(&mdl, f32::NAN), REST_X);

    mdl.sequences[0].flags |= AnimationFlags::LOOPING;
    assert_eq!(at(&mdl, 1.5), REST_X + 10.0);
    assert_eq!(at(&mdl, -0.5), REST_X + 10.0);
}

#[test]
fn cycle_rate_is_fps_over_frame_span() {
    let mdl = rle_model(&[0, 10, 20, 30]);
    assert!((mdl.cycle_rate(0, &[]) - 10.0).abs() < 1e-4);
    assert_eq!(mdl.cycle_rate(99, &[]), 0.0);
}

#[test]
fn delta_sequence_adds_onto_the_pose_under_it() {
    let animations = [
        Anim {
            name: "@base",
            frames: 1,
            sections: vec![Section { external: false, data: moving_child(&[5], false) }],
            ..Default::default()
        },
        Anim {
            name: "@nudge",
            flags: AnimationFlags::DELTA.bits(),
            frames: 1,
            sections: vec![Section { external: false, data: moving_child(&[2], true) }],
            ..Default::default()
        },
    ];
    let mut nudge = Seq::of("nudge", 1);
    nudge.flags = AnimationFlags::DELTA.bits();
    let mdl = Mdl::from_bytes(&build(["root", "child"], &animations, &[Seq::of("base", 0), nudge], &[]).mdl).unwrap();

    let mut pose = Pose::rest(&mdl);
    pose.accumulate(&mdl, 0, 0.0, 1.0, &[]);
    pose.accumulate(&mdl, 1, 0.0, 1.0, &[]);
    assert_eq!(pose.bones[1].position[0], REST_X + 5.0 + 2.0);

    pose.reset(&mdl);
    pose.accumulate(&mdl, 1, 0.0, 0.5, &[]);
    assert_eq!(pose.bones[1].position[0], REST_X + 1.0);
}

#[test]
fn frame_animation_reads_every_bone_flag() {
    // Old encodings: constant Quaternion48 + Vector48 on the root, per-frame Quaternion48 + Vector48 on the child
    let old = frame_block(
        &[0x02 | 0x01, 0x08 | 0x04],
        &[quat48(QUARTER_TURN), vector48([1.0, 2.0, 3.0])].concat(),
        &[
            [quat48([0.0, 0.0, 0.0, 1.0]), vector48([4.0, 0.0, 0.0])].concat(),
            [quat48(QUARTER_TURN), vector48([8.0, 0.0, 0.0])].concat(),
        ],
    );
    // New encodings: constant Quaternion48S + Vector on the root, per-frame Quaternion48S + Vector on the child
    let new = frame_block(
        &[0x40 | 0x20, 0x80 | 0x10],
        &[quat48s(QUARTER_TURN), vector([1.5, 2.5, 3.5])].concat(),
        &[
            [quat48s([0.0, 0.0, 0.0, 1.0]), vector([4.5, 0.0, 0.0])].concat(),
            [quat48s(QUARTER_TURN), vector([8.5, 0.0, 0.0])].concat(),
        ],
    );
    let animation = |name, block: Vec<u8>| Anim {
        name,
        flags: AnimationFlags::FRAME_ANIM.bits(),
        frames: 2,
        sections: vec![Section { external: false, data: Data::Frames(block) }],
        ..Default::default()
    };
    let animations = [animation("@old", old), animation("@new", new)];
    let mdl = Mdl::from_bytes(&build(["root", "child"], &animations, &[Seq::of("old", 0), Seq::of("new", 1)], &[]).mdl).unwrap();

    let old_start = Pose::from_sequence(&mdl, 0, 0.0, &[]);
    let old_end = Pose::from_sequence(&mdl, 0, 1.0, &[]);
    assert!(same_rotation(old_start.bones[0].rotation, QUARTER_TURN));
    assert!(close(old_start.bones[0].position, [1.0, 2.0, 3.0]));
    assert!(same_rotation(old_start.bones[1].rotation, [0.0, 0.0, 0.0, 1.0]));
    assert!(close(old_start.bones[1].position, [4.0, 0.0, 0.0]));
    assert!(same_rotation(old_end.bones[1].rotation, QUARTER_TURN));
    assert!(close(old_end.bones[1].position, [8.0, 0.0, 0.0]));

    let new_start = Pose::from_sequence(&mdl, 1, 0.0, &[]);
    let new_middle = Pose::from_sequence(&mdl, 1, 0.5, &[]);
    assert!(same_rotation(new_start.bones[0].rotation, QUARTER_TURN));
    assert!(close(new_start.bones[0].position, [1.5, 2.5, 3.5]));
    assert!(close(new_middle.bones[1].position, [6.5, 0.0, 0.0]));
}

#[test]
fn sections_hand_over_and_keep_the_last_frame_apart() {
    // 5 frames in sections of 2: [0, 1, 2], [2, 3, 4], [4], and the last frame alone
    let frame = |x: f32| vector([x, 0.0, 0.0]);
    let section = |xs: &[f32]| Section {
        external: false,
        data: Data::Frames(frame_block(&[0x00, 0x10], &[], &xs.iter().map(|&x| frame(x)).collect::<Vec<_>>())),
    };
    let animation = Anim {
        name: "@long",
        flags: AnimationFlags::FRAME_ANIM.bits(),
        frames: 5,
        section_frames: 2,
        sections: vec![section(&[0.0, 10.0, 20.0]), section(&[20.0, 30.0, 40.0]), section(&[40.0]), section(&[40.0])],
    };
    let mdl = Mdl::from_bytes(&build(["root", "child"], &[animation], &[Seq::of("long", 0)], &[]).mdl).unwrap();

    assert_eq!(mdl.animations[0].sections.len(), 4);
    let at = |cycle: f32| Pose::from_sequence(&mdl, 0, cycle, &[]).bones[1].position[0];
    for frame in 0..5 {
        assert_eq!(at(frame as f32 / 4.0), frame as f32 * 10.0, "frame {frame}");
    }
    assert!((at(1.5 / 4.0) - 15.0).abs() < 1e-4);
    assert!((at(2.5 / 4.0) - 25.0).abs() < 1e-4);
}

#[test]
fn external_sections_play_once_the_ani_is_loaded() {
    let animation = Anim {
        name: "@far",
        frames: 2,
        sections: vec![Section { external: true, data: moving_child(&[0, 6], false) }],
        ..Default::default()
    };
    let built = build(["root", "child"], &[animation], &[Seq::of("far", 0)], &[]);
    let mut mdl = Mdl::from_bytes(&built.mdl).unwrap();

    assert_eq!(mdl.animation_file, "models/test/anims.ani");
    assert!(matches!(mdl.animations[0].sections[0], AnimationSection::External(_)));
    assert_eq!(Pose::from_sequence(&mdl, 0, 1.0, &[]), Pose::rest(&mdl));

    let mut wrong = built.ani.clone();
    wrong[0] = b'X';
    assert!(matches!(
        mdl.load_animation_blocks(&wrong).unwrap_err(),
        Error::InvalidSignature { file: FileKind::Ani, .. }
    ));

    mdl.load_animation_blocks(&built.ani).unwrap();
    assert_eq!(Pose::from_sequence(&mdl, 0, 1.0, &[]).bones[1].position[0], REST_X + 6.0);
}

fn grid_model(keys: Vec<f32>, weights: Vec<f32>) -> Mdl {
    let still = |name, x: i16| Anim {
        name,
        frames: 1,
        sections: vec![Section { external: false, data: moving_child(&[x], false) }],
        ..Default::default()
    };
    let mut aim = Seq::of("aim", 0);
    aim.grid = [2, 1];
    aim.animations = vec![0, 1];
    aim.parameters = [0, -1];
    aim.starts = [-90.0, 0.0];
    aim.ends = [90.0, 1.0];
    aim.keys = keys;
    aim.weights = weights;
    Mdl::from_bytes(&build(["root", "child"], &[still("@left", 0), still("@right", 10)], &[aim], &[("aim_yaw", -90.0, 90.0)]).mdl).unwrap()
}

#[test]
fn blend_grid_follows_the_pose_parameter() {
    let mdl = grid_model(Vec::new(), Vec::new());
    assert_eq!(mdl.pose_parameter_by_name("AIM_YAW"), Some(0));
    assert_eq!(mdl.default_pose_parameters(), [0.0]);

    let at = |yaw: f32| Pose::from_sequence(&mdl, 0, 0.0, &[yaw]).bones[1].position[0];
    assert_eq!(at(-90.0), REST_X);
    assert_eq!(at(90.0), REST_X + 10.0);
    assert!((at(0.0) - (REST_X + 5.0)).abs() < 1e-4);
    assert_eq!(Pose::from_sequence(&mdl, 0, 0.0, &[]), Pose::from_sequence(&mdl, 0, 0.0, &[0.0]));
}

#[test]
fn pose_keys_place_the_grid_columns() {
    // Columns at -90 and -45: everything past -45 sits on the second one
    let mdl = grid_model(vec![-90.0, -45.0], Vec::new());
    let at = |yaw: f32| Pose::from_sequence(&mdl, 0, 0.0, &[yaw]).bones[1].position[0];
    assert!((at(-67.5) - (REST_X + 5.0)).abs() < 1e-4);
    assert_eq!(at(0.0), REST_X + 10.0);
}

#[test]
fn zero_bone_weight_leaves_the_bone_alone() {
    let mdl = grid_model(Vec::new(), vec![1.0, 0.0]);
    let mut pose = Pose::rest(&mdl);
    pose.bones[1].position[0] = 123.0;
    pose.accumulate(&mdl, 0, 0.0, 1.0, &[90.0]);
    assert_eq!(pose.bones[1].position[0], 123.0);
}

#[test]
fn world_and_skinning_into_match_the_allocating_versions() {
    let mdl = rle_model(&[0, 10, 20]);
    let pose = Pose::from_sequence(&mdl, 0, 0.5, &[]);
    let mut world = vec![[[0.0; 4]; 3]; mdl.bones.len()];
    let mut skinning = world.clone();
    pose.world_into(&mdl, &mut world);
    pose.skinning_into(&mdl, &mut skinning);

    assert_eq!(world, pose.world(&mdl));
    assert_eq!(skinning, pose.skinning(&mdl));
    assert_eq!(world[1][0][3], REST_X + 10.0);
}

#[test]
fn include_maps_bones_by_name_and_keeps_existing_sequences() {
    let base = Mdl::from_bytes(&build(["root", "child"], &[], &[], &[]).mdl);
    let mut base = base.unwrap();

    // Bones swapped on purpose: the included child is bone 0 there
    let walk = Anim {
        name: "@walk",
        frames: 2,
        sections: vec![Section { external: false, data: Data::Rle(vec![(0, 0x04, value_pointer(0, &[0, 4]))]) }],
        ..Default::default()
    };
    let other = build(["child", "root"], &[walk], &[Seq::of("walk", 0)], &[]);
    let mut other = Mdl::from_bytes(&other.mdl).unwrap();
    // Rest of bone 0 in `other` is the origin, so the track base is 0 there
    other.sequences.push(other.sequences[0].clone());
    other.sequences[1].name = "WALK".into();

    base.include(other);
    assert_eq!(base.sequences.len(), 1, "same name lands on the same sequence");
    assert_eq!(base.sequence_by_name("walk"), Some(0));
    let pose = Pose::from_sequence(&base, 0, 1.0, &[]);
    assert_eq!(pose.bones[1].position[0], 4.0);
    assert_eq!(pose.bones[0], Pose::rest(&base).bones[0]);
}

#[test]
fn include_replaces_forward_declared_sequences() {
    let mut declared = Seq::of("idle", 0);
    declared.flags = AnimationFlags::OVERRIDE.bits();
    declared.animations = vec![];
    declared.grid = [0, 0];
    let mut base = Mdl::from_bytes(&build(["root", "child"], &[], &[declared], &[]).mdl).unwrap();

    let idle = Anim {
        name: "@idle",
        frames: 1,
        sections: vec![Section { external: false, data: moving_child(&[3], false) }],
        ..Default::default()
    };
    let other = Mdl::from_bytes(&build(["root", "child"], &[idle], &[Seq::of("idle", 0)], &[]).mdl).unwrap();
    base.include(other);

    assert_eq!(base.sequences.len(), 1);
    assert!(!base.sequences[0].flags.contains(AnimationFlags::OVERRIDE));
    assert_eq!(Pose::from_sequence(&base, 0, 0.0, &[]).bones[1].position[0], REST_X + 3.0);
}

#[test]
fn corrupted_animation_bytes_never_panic_playback() {
    let animations = [
        Anim {
            name: "@rle",
            frames: 3,
            sections: vec![Section { external: false, data: moving_child(&[0, 10, 20], false) }],
            ..Default::default()
        },
        Anim {
            name: "@frames",
            flags: AnimationFlags::FRAME_ANIM.bits(),
            frames: 2,
            sections: vec![Section {
                external: false,
                data: Data::Frames(frame_block(&[0x80 | 0x10, 0x08 | 0x04], &[], &[vec![0; 30], vec![0; 30]])),
            }],
            ..Default::default()
        },
    ];
    let mut aim = Seq::of("aim", 0);
    aim.grid = [2, 1];
    aim.animations = vec![0, 1];
    aim.parameters = [0, -1];
    let clean = build(["root", "child"], &animations, &[Seq::of("rle", 0), aim], &[("aim", 0.0, 1.0)]).mdl;
    let first_animation = common::read_i32(&clean, mdl_header::ANIMATIONS + 4) as usize;

    let mut state = 0x2545_f491u32;
    for _ in 0..2000 {
        let mut bytes = clean.clone();
        for _ in 0..4 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let at = first_animation + (state as usize) % (bytes.len() - first_animation);
            bytes[at] = (state >> 8) as u8;
        }
        let Ok(mdl) = Mdl::from_bytes(&bytes) else {
            continue;
        };
        for sequence in 0..mdl.sequences.len() {
            for cycle in [0.0, 0.3, 0.999, 1.0] {
                let pose = Pose::from_sequence(&mdl, sequence, cycle, &[0.5]);
                let _ = pose.skinning(&mdl);
                let _ = mdl.cycle_rate(sequence, &[0.5]);
            }
        }
    }
}

#[test]
fn playing_a_model_stops_allocating_after_the_first_frame() {
    let still = |name, x: i16| Anim {
        name,
        frames: 3,
        sections: vec![Section { external: false, data: moving_child(&[x, x + 1, x + 2], false) }],
        ..Default::default()
    };
    let nudge = Anim {
        name: "@nudge",
        flags: AnimationFlags::DELTA.bits(),
        frames: 1,
        sections: vec![Section { external: false, data: moving_child(&[1], true) }],
        ..Default::default()
    };
    let mut aim = Seq::of("aim", 0);
    aim.grid = [2, 1];
    aim.animations = vec![0, 1];
    aim.parameters = [0, -1];
    aim.starts = [-90.0, 0.0];
    aim.ends = [90.0, 1.0];
    let mut gesture = Seq::of("gesture", 2);
    gesture.flags = AnimationFlags::DELTA.bits();
    let built = build(
        ["root", "child"],
        &[still("@left", 0), still("@right", 10), nudge],
        &[aim, gesture],
        &[("aim_yaw", -90.0, 90.0)],
    );
    let mdl = Mdl::from_bytes(&built.mdl).unwrap();

    let parameters = [30.0];
    let mut pose = Pose::rest(&mdl);
    let mut skinning = vec![[[0.0; 4]; 3]; mdl.bones.len()];
    let mut frame = |pose: &mut Pose, step: usize| {
        pose.reset(&mdl);
        pose.accumulate(&mdl, 0, step as f32 * 0.013, 1.0, &parameters);
        pose.accumulate(&mdl, 1, 0.0, 0.5, &parameters);
        pose.skinning_into(&mdl, &mut skinning);
    };
    frame(&mut pose, 0);

    COUNTING.with(|counting| counting.set(true));
    for step in 1..100 {
        frame(&mut pose, step);
    }
    COUNTING.with(|counting| counting.set(false));
    assert_eq!(ALLOCATIONS.with(std::cell::Cell::get), 0);
    assert!(pose.bones[1].position[0] > REST_X);
}

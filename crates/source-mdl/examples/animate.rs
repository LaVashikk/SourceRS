//! Poses a model from a VPK and writes it as OBJ, for eyeballing animations in Blender
//!
//! `cargo run --example animate -- path/to/pak01_dir.vpk models/player/ballbot/ballbot.mdl walk_all 0.5 > posed.obj`

use source_mdl::{GeometryOptions, Mdl, Pose, StudioModel};
use source_vpk::Vpk;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [vpk, name, sequence, rest @ ..] = args.as_slice() else {
        eprintln!("usage: animate <pak_dir.vpk> <models/...mdl> <sequence> [seconds]");
        std::process::exit(1);
    };
    let seconds: f32 = rest
        .first()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.0);

    let vpk = Vpk::open(vpk).unwrap_or_else(|error| panic!("{vpk}: {error}"));
    let model = load(&vpk, name);
    let mdl = model.mdl();
    let Some(index) = mdl.sequence_by_name(sequence) else {
        let names: Vec<&str> = mdl.sequences.iter().map(|sequence| sequence.name.as_str()).collect();
        eprintln!("no sequence `{sequence}`, the model has: {}", names.join(" "));
        std::process::exit(1);
    };

    let cycle = cycle_at(mdl, index, seconds);
    let pose = Pose::from_sequence(mdl, index, cycle, &[]);
    let geometry = model
        .geometry(&GeometryOptions { skinning: pose.skinning(mdl), ..Default::default() })
        .unwrap();

    println!("# {name} {sequence} at cycle {cycle}");
    for vertex in &geometry.vertices {
        let [x, y, z] = vertex.position;
        println!("v {x} {y} {z}");
    }
    for mesh in &geometry.meshes {
        for triangle in mesh.indices.chunks_exact(3) {
            println!("f {} {} {}", triangle[0] + 1, triangle[1] + 1, triangle[2] + 1);
        }
    }
}

/// Where `sequence` is after playing for `seconds`
fn cycle_at(mdl: &Mdl, sequence: usize, seconds: f32) -> f32 {
    // TODO
    todo!();
}

/// The model with its `.ani` and every `$includemodel`, merged the same way `ModelSystem` does it
fn load(vpk: &Vpk, name: &str) -> StudioModel {
    let stem = name.strip_suffix(".mdl").unwrap_or(name);
    let vtx = [".dx90.vtx", ".vtx", ".dx80.vtx", ".sw.vtx"]
        .iter()
        .find_map(|suffix| vpk.read(&format!("{stem}{suffix}")).ok())
        .expect("no .vtx next to the model");
    let mut model = StudioModel::from_bytes(
        &vpk.read(name).expect("model not in the VPK"),
        &vpk.read(&format!("{stem}.vvd")).expect("no .vvd next to the model"),
        &vtx,
    )
    .unwrap();
    if let Some(ani) = read_ani(vpk, model.mdl()) {
        model.load_animation_blocks(&ani).unwrap();
    }

    let mut visited = vec![name.to_owned()];
    let mut pending: Vec<String> = model.mdl().include_models.iter().rev().cloned().collect();
    while let Some(include) = pending.pop() {
        let include = include.replace('\\', "/").to_ascii_lowercase();
        if visited.contains(&include) {
            continue;
        }
        visited.push(include.clone());
        let Some(mut mdl) = vpk
            .read(&include)
            .ok()
            .and_then(|bytes| Mdl::from_bytes(&bytes).ok())
        else {
            continue;
        };
        if let Some(ani) = read_ani(vpk, &mdl) {
            mdl.load_animation_blocks(&ani).unwrap();
        }
        pending.extend(mdl.include_models.iter().rev().cloned());
        model.include(mdl);
    }
    model
}

fn read_ani(vpk: &Vpk, mdl: &Mdl) -> Option<Vec<u8>> {
    let path = mdl.animation_file.replace('\\', "/").to_ascii_lowercase();
    (!path.is_empty()).then(|| vpk.read(&path).ok()).flatten()
}

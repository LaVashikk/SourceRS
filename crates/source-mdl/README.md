# source-mdl

Pure Rust access to Source Engine studio models: MDL, VVD, and VTX.

The core reads MDL 44-49, VVD 4, and VTX 7 from byte slices or paths and does not depend on game search paths or material parsers. `Mdl` loads on its own for metadata-only use; `StudioModel` validates the three files against each other and extracts geometry for a selected LOD, skin, and bodygroup set. Parsed data is plain structs with public fields.

## Example

```rust,no_run
use source_mdl::{GeometryOptions, StudioModel};

fn main() -> Result<(), source_mdl::Error> {
    // Finds prop.vvd and prop.dx90.vtx (or .vtx, .dx80.vtx, .sw.vtx) next to it.
    let model = StudioModel::open("prop.mdl")?;
    let geometry = model.geometry(&GeometryOptions { lod: 0, skin: 0, ..Default::default() })?;

    for mesh in &geometry.meshes {
        println!(
            "{} triangles, material {:?}",
            mesh.indices.len() / 3,
            mesh.material.path_candidates,
        );
    }
    Ok(())
}
```

Animation follows the engine's `AccumulatePose`: a `Pose` starts at rest and every `accumulate` call plays a sequence over it, so crossfades and delta gestures are just more calls. Playback does not fail: animation data that is missing or broken leaves the bones at rest, the way the engine does.

```rust,no_run
use source_mdl::{GeometryOptions, Pose, StudioModel};

fn main() -> Result<(), source_mdl::Error> {
    // Also loads the .ani next to it when the model keeps animations there
    let model = StudioModel::open("turret.mdl")?;
    let mdl = model.mdl();
    let idle = mdl.sequence_by_name("idle").unwrap_or(0);
    let rate = mdl.cycle_rate(idle, &[]); // cycles per second

    // Pose parameters are in QC units, indexed like `mdl.pose_parameters`
    let mut parameters = mdl.default_pose_parameters();
    if let Some(yaw) = mdl.pose_parameter_by_name("aim_yaw") {
        parameters[yaw] = 30.0;
    }

    // Keep the pose and the palette around: after the first frame nothing allocates
    let mut pose = Pose::rest(mdl);
    let mut palette = vec![[[0.0; 4]; 3]; mdl.bones.len()];
    for frame in 0..60 {
        let seconds = frame as f32 / 60.0;
        pose.reset(mdl);
        pose.accumulate(mdl, idle, seconds * rate, 1.0, &parameters);
        pose.skinning_into(mdl, &mut palette); // upload to the GPU
    }

    // Or skin on the CPU
    let geometry = model.geometry(&GeometryOptions { skinning: palette, ..Default::default() })?;
    println!("{} posed vertices", geometry.vertices.len());
    Ok(())
}
```

With the `model_system` feature, `ModelSystem` loads models through `source-fs`, caches them, merges their `.ani` and `$includemodel`s in, and resolves their materials through the `source_vmt::MaterialSystem` it owns:

```rust,ignore
use source_mdl::{GeometryOptions, ModelSystem};

let mut models = ModelSystem::from_path("path/to/portal2")?;
let model = models.get_model("props/metal_box")?;
let geometry = model.geometry(&GeometryOptions::default())?;
for mesh in &geometry.meshes {
    let vmt = models.get_material(&mesh.material)?;
}
```

## Support

| Feature | Status |
| --- | --- |
| MDL 44-49 header, bones, bone controllers, hitbox sets | Supported |
| Materials, material directories, skin families | Supported |
| Body parts, models, meshes, per-LOD vertex counts | Supported |
| RLE and frame-by-frame (`STUDIO_FRAMEANIM`) animation, sections, external `.ani` blocks | Supported |
| Sequence playback: frame interpolation, blend grids and pose parameters, delta sequences, bone weights, auto layers | Supported |
| `$includemodel` merging | Supported |
| VVD 4 vertices, tangents, and LOD fixups | Supported |
| VTX 7 strip groups, strips, and LOD material replacements | Supported |
| Triangle-list extraction for LOD, skin, and bodygroup selections | Supported |
| Rest pose, bone palettes, CPU skinning | Experimental |
| IK, local hierarchy, root motion, world-space blending, flexes, attachments, eyeballs, PHY | Not part of this release |
| Console variants, MDL versions after 49, Source 2 models | Not part of this release |
| Writing | Not part of this release |

Animation data that fails to parse does not fail the model: the section becomes `AnimationSection::Unsupported` with the reason, and plays as the rest pose.

## License
MIT License.

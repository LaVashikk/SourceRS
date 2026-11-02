use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use source_fs::{DefaultPack, FileSystem, PackFile, asset_path};
use source_vmt::{MaterialSystem, Vmt};

use crate::studio::VTX_EXTENSIONS;
use crate::{Error, MaterialReference, Mdl, Result, StudioModel};

/// Loads and caches studio models through a game's search paths, and resolves their materials through the [`MaterialSystem`] it owns
pub struct ModelSystem<P: PackFile = DefaultPack> {
    /// Also holds the filesystem and the search path both systems use
    pub materials: MaterialSystem<P>,
    cache: HashMap<String, Arc<StudioModel>>,
}

impl ModelSystem<DefaultPack> {
    /// Loads the filesystem of a game directory (the one containing `gameinfo.txt`)
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self::new(source_fs::create_fs(path)?))
    }
}

impl<P: PackFile> ModelSystem<P> {
    pub fn new(fs: FileSystem<P>) -> Self {
        Self { materials: MaterialSystem::new(fs), cache: HashMap::new() }
    }

    /// Sets the search path group (e.g. "game", "mod") for models and materials
    pub fn with_search_path(mut self, path: &str) -> Self {
        self.materials.search_path = path.to_owned();
        self
    }

    pub fn fs(&self) -> &FileSystem<P> {
        &self.materials.fs
    }

    /// Loads a model by name (`props/box`, `models/props/box.mdl`) with the `.vvd` and `.vtx` next to it,
    /// its `.ani` and every `$includemodel` merged in. Loaded models are cached by path
    pub fn get_model(&mut self, name: &str) -> Result<Arc<StudioModel>> {
        let path = model_path(name);
        if let Some(model) = self.cache.get(&path) {
            return Ok(Arc::clone(model));
        }

        let fs = &self.materials.fs;
        let search_path = &self.materials.search_path;
        let stem = path.strip_suffix(".mdl").unwrap_or(&path);
        let vtx = VTX_EXTENSIONS
            .iter()
            .map(|extension| format!("{stem}.{extension}"))
            .find(|vtx| fs.exists(vtx, search_path))
            .unwrap_or_else(|| format!("{stem}.{}", VTX_EXTENSIONS[0]));
        let mut model = StudioModel::from_parts(
            self.load_mdl(&path)?,
            &fs.read(&format!("{stem}.vvd"), search_path)?,
            &fs.read(&vtx, search_path)?,
        )?;

        // todo exp & boken: Depth first like AppendModels: an include, then its own includes, then the next one
        // Every one of them is merged straight into this model, so its bones are what all of them get mapped against
        let mut visited = vec![path.clone()];
        let mut pending: Vec<String> = model.mdl().include_models.iter().rev().cloned().collect();
        while let Some(include) = pending.pop() {
            let include = model_path(&include);
            if visited.contains(&include) {
                continue;
            }
            
            visited.push(include.clone());

            // A missing or broken include is skipped, same as FindModel coming back empty
            let Ok(mdl) = self.load_mdl(&include) else {
                continue;
            };
            
            pending.extend(mdl.include_models.iter().rev().cloned());
            model.include(mdl);
        }

        let model = Arc::new(model);
        self.cache.insert(path, Arc::clone(&model));
        Ok(model)
    }

    /// An MDL with the `.ani` it declares, when the filesystem has one
    fn load_mdl(&self, path: &str) -> Result<Mdl> {
        let fs = &self.materials.fs;
        let search_path = &self.materials.search_path;
        let mut mdl = Mdl::from_bytes(&fs.read(path, search_path)?)?;

        let ani = mdl
            .animation_file
            .replace('\\', "/")
            .to_ascii_lowercase();
        if !ani.is_empty() && fs.exists(&ani, search_path) {
            mdl.load_animation_blocks(&fs.read(&ani, search_path)?)?;
        }
        
        Ok(mdl)
    }

    /// Resolves the VMT of a mesh material, with patch materials applied
    pub fn get_material(&mut self, reference: &MaterialReference) -> Result<Arc<Vmt>> {
        // todo todo todo here!!!!!
        let candidates = &reference.path_candidates;
        // Same as the engine: the first `$cdmaterials` dir that actually has the file wins
        // So a broken VMT there is an error, we don't quietly skip to the next dir
        // Nothing found at all? MaterialSystem reports the miss or hands out its fallback
        let path = match candidates.as_slice() {
            [only] => only.as_str(),
            _ => candidates
                .iter()
                .find(|path| {
                    self.fs()
                        .find_asset(path, "materials", "vmt", &self.materials.search_path)
                        .is_some()
                })
                .or(candidates.first())
                .map_or("", String::as_str),
        };

        self.materials
            .get_resolved_material(path)
            .map_err(|source| Error::Material { path: path.to_owned(), source })
    }
}

fn model_path(name: &str) -> String {
    asset_path(name, "models", "mdl")
        .replace('\\', "/")
        .to_ascii_lowercase()
}

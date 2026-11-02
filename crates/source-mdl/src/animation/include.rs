//! `$includemodel`: another model's sequences merged into this one the way `virtualmodel_t` lays them out (studio_virtualmodel.cpp)

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use super::{AnimationFlags, AnimationSection, Sequence};
use crate::Mdl;

impl Mdl {
    /// Merges an `$includemodel` into this model
    ///
    /// Bones and pose parameters are matched by name, case-insensitively.
    /// Animations and sequences this model already has by name win, except sequences flagged [`AnimationFlags::OVERRIDE`], which the included ones replace.
    /// Tracks of bones this model doesn't have are dropped.
    /// Load the `.ani` of `other` before including it, external sections can't be decoded afterwards
    pub fn include(&mut self, other: Mdl) {
        let Mdl { bones, animations, sequences, pose_parameters, .. } = other;

        let bone_map: Vec<Option<usize>> = bones
            .iter()
            .map(|bone| {
                self.bones
                    .iter()
                    .position(|own| own.name.eq_ignore_ascii_case(&bone.name))
            })
            .collect();

        let parameter_map: Vec<usize> = pose_parameters
            .into_iter()
            .map(|parameter| {
                let found = self
                    .pose_parameters
                    .iter()
                    .position(|own| own.name.eq_ignore_ascii_case(&parameter.name));
                match found {
                    Some(index) => {
                        // Same name in both: the range grows to cover both of them
                        let own = &mut self.pose_parameters[index];
                        let values = [own.start, own.end, parameter.start, parameter.end];
                        own.start = values.into_iter().fold(f32::INFINITY, f32::min);
                        own.end = values.into_iter().fold(f32::NEG_INFINITY, f32::max);
                        index
                    }
                    None => {
                        self.pose_parameters.push(parameter);
                        self.pose_parameters.len() - 1
                    }
                }
            })
            .collect();

        let mut animation_names: HashMap<String, usize> = HashMap::new();
        for (index, animation) in self.animations.iter().enumerate() {
            animation_names
                .entry(animation.name.to_ascii_lowercase())
                .or_insert(index);
        }

        // todo: move to func?
        let animation_map: Vec<usize> = animations
            .into_iter()
            .map(|mut animation| match animation_names.entry(animation.name.to_ascii_lowercase()) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    for section in &mut animation.sections {
                        match section {
                            AnimationSection::Tracks(tracks) => tracks.retain_mut(|track| match bone_map.get(track.bone) {
                                Some(&Some(bone)) => {
                                    track.bone = bone;
                                    true
                                }
                                _ => false,
                            }),

                            AnimationSection::External(_) => {
                                *section = AnimationSection::Unsupported("external .ani of an included model was not loaded".to_string());
                            }

                            AnimationSection::Unsupported(_) => {}
                        }
                    }
                    self.animations.push(animation);
                    *entry.insert(self.animations.len() - 1)
                }
            })
            .collect();

        // Where every included sequence lands first, auto layers can point at sequences coming in with this same include
        let mut slots: HashMap<String, (usize, bool)> = HashMap::new();
        for (index, sequence) in self.sequences.iter().enumerate() {
            slots
                .entry(sequence.name.to_ascii_lowercase())
                .or_insert((index, sequence.flags.contains(AnimationFlags::OVERRIDE)));
        }

        let mut next = self.sequences.len();
        let placement: Vec<(usize, bool)> = sequences
            .iter()
            .map(|sequence| {
                let overrides = sequence.flags.contains(AnimationFlags::OVERRIDE);
                match slots.entry(sequence.name.to_ascii_lowercase()) {
                    // The one we have is only a forward declaration, the real thing replaces it
                    Entry::Occupied(mut entry) if entry.get().1 => {
                        entry.get_mut().1 = overrides;
                        (entry.get().0, true)
                    }
                    Entry::Occupied(entry) => (entry.get().0, false),
                    Entry::Vacant(entry) => {
                        entry.insert((next, overrides));
                        next += 1;
                        (next - 1, true)
                    }
                }
            })
            .collect();

        let sequence_map: Vec<usize> = placement.iter().map(|&(index, _)| index).collect();
        for (sequence, (index, write)) in sequences.into_iter().zip(placement) {
            if !write {
                continue;
            }
            
            let sequence = Sequence {
                animations: sequence
                    .animations
                    .iter()
                    .map(|&animation| animation_map.get(animation).copied().unwrap_or(0))
                    .collect(),
                blend_axes: sequence.blend_axes.clone().map(|axis| {
                    let mut axis = axis?;
                    axis.parameter = *parameter_map.get(axis.parameter)?;
                    Some(axis)
                }),
                // Bones the included model doesn't have get weight 0, same as boneMap -1 in SlerpBones
                // todo: the engine starts those untracked bones from the INCLUDED model's rest pose (pSeqbone), we use ours. same skeletons in practice, but who knows what gmod proportion hacks do with it
                bone_weights: self
                    .bones
                    .iter()
                    .map(|own| {
                        bones
                            .iter()
                            .position(|bone| bone.name.eq_ignore_ascii_case(&own.name))
                            .map_or(0.0, |bone| sequence.bone_weight(bone))
                    })
                    .collect(),
                auto_layers: sequence
                    .auto_layers
                    .iter()
                    .filter_map(|layer| {
                        let mut layer = layer.clone();
                        layer.sequence = *sequence_map.get(layer.sequence)?;
                        layer.parameter = layer
                            .parameter
                            .and_then(|parameter| parameter_map.get(parameter).copied());
                        Some(layer)
                    })
                    .collect(),
                cycle_parameter: sequence
                    .cycle_parameter
                    .and_then(|parameter| parameter_map.get(parameter).copied()),
                ..sequence
            };

            if index == self.sequences.len() {
                self.sequences.push(sequence);
            } else {
                self.sequences[index] = sequence;
            }
        }
    }
}

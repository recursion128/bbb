use std::collections::{BTreeMap, HashMap, HashSet};

use super::{
    classify_model_shape, simplify_model_shape, BlockFaceTextures, BlockModelDisplayContext,
    BlockModelDisplayTransform, BlockModelDisplayTransforms, BlockModelFace, BlockModelGuiLight,
    BlockModelShape, RawBlockElement, RawBlockModel,
};
use crate::resources::ResourceLocation;

pub(crate) const MAX_MODEL_PARENT_DEPTH: usize = 256;

#[derive(Debug, Clone, Default)]
pub(crate) struct ResolvedBlockModel {
    textures: BTreeMap<String, TextureSlotEntry>,
    faces: [Option<ResolvedModelFace>; 6],
    ambient_occlusion: Option<bool>,
    gui_light: Option<BlockModelGuiLight>,
    display_transforms: ResolvedBlockModelDisplayTransforms,
    inherits_builtin_generated: bool,
    has_explicit_empty_elements: bool,
    inherits_missing_parent_geometry: bool,
    /// Exact geometry before rotation; `shape()` adds the fast paths.
    pub(crate) shape: BlockModelShape,
}

#[derive(Debug, Clone, Default)]
struct ResolvedBlockModelDisplayTransforms {
    transforms: [Option<BlockModelDisplayTransform>; 9],
}

impl ResolvedBlockModelDisplayTransforms {
    fn set(&mut self, context: BlockModelDisplayContext, transform: BlockModelDisplayTransform) {
        self.transforms[context.index()] = Some(transform);
    }

    fn get(&self, context: BlockModelDisplayContext) -> BlockModelDisplayTransform {
        self.transforms[context.index()].unwrap_or_default()
    }

    fn to_display_transforms(&self) -> BlockModelDisplayTransforms {
        BlockModelDisplayTransforms {
            third_person_left_hand: self.get(BlockModelDisplayContext::ThirdPersonLeftHand),
            third_person_right_hand: self.get(BlockModelDisplayContext::ThirdPersonRightHand),
            first_person_left_hand: self.get(BlockModelDisplayContext::FirstPersonLeftHand),
            first_person_right_hand: self.get(BlockModelDisplayContext::FirstPersonRightHand),
            head: self.get(BlockModelDisplayContext::Head),
            gui: self.get(BlockModelDisplayContext::Gui),
            ground: self.get(BlockModelDisplayContext::Ground),
            fixed: self.get(BlockModelDisplayContext::Fixed),
            on_shelf: self.get(BlockModelDisplayContext::OnShelf),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedTextureReference {
    pub(super) id: String,
    pub(super) force_translucent: bool,
}

/// Vanilla `TextureSlots.java:55-61, 85, 162-166`: slot map entries are either `#`-prefixed
/// references to another slot or literal sprite materials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TextureSlotEntry {
    Reference(String),
    Literal(ResolvedTextureReference),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedModelFace {
    texture: String,
    tint_index: Option<i32>,
}

impl ResolvedBlockModel {
    pub(crate) fn use_ambient_occlusion(&self) -> bool {
        self.ambient_occlusion.unwrap_or(true)
    }

    pub(crate) fn gui_light(&self) -> BlockModelGuiLight {
        self.gui_light.unwrap_or_default()
    }

    pub(crate) fn display_transforms(&self) -> BlockModelDisplayTransforms {
        self.display_transforms.to_display_transforms()
    }

    pub(crate) fn inherits_builtin_generated(&self) -> bool {
        self.inherits_builtin_generated
    }

    pub(crate) fn has_explicit_empty_elements(&self) -> bool {
        self.has_explicit_empty_elements
    }

    pub(crate) fn inherits_missing_parent_geometry(&self) -> bool {
        self.inherits_missing_parent_geometry
    }

    pub(crate) fn texture_slots(&self) -> BTreeMap<String, (String, bool)> {
        self.textures
            .iter()
            .filter_map(|(slot, entry)| {
                resolve_slot_entry(&self.textures, Some(slot), entry)
                    .map(|texture| (slot.clone(), (texture.id, texture.force_translucent)))
            })
            .collect()
    }

    /// The unrotated shape with the `Cube`/`Cross` fast paths applied.
    pub(crate) fn shape(&self) -> BlockModelShape {
        match self.face_textures() {
            Some(face_textures) => simplify_model_shape(self.shape.clone(), &face_textures),
            None => self.shape.clone(),
        }
    }

    pub(crate) fn face_textures(&self) -> Option<BlockFaceTextures> {
        let resolved_faces: [Option<ResolvedTextureReference>; 6] = std::array::from_fn(|index| {
            self.faces[index]
                .as_ref()
                .and_then(|face| resolve_texture_alias(&self.textures, &face.texture))
        });
        let fallback = self
            .textures
            .get("particle")
            .and_then(|entry| resolve_slot_entry(&self.textures, Some("particle"), entry))
            .or_else(|| resolved_faces.iter().find_map(Clone::clone))?;
        Some(BlockFaceTextures {
            textures: std::array::from_fn(|index| {
                resolved_faces[index]
                    .as_ref()
                    .unwrap_or(&fallback)
                    .id
                    .clone()
            }),
            force_translucent: std::array::from_fn(|index| {
                resolved_faces[index]
                    .as_ref()
                    .unwrap_or(&fallback)
                    .force_translucent
            }),
            tint_indices: std::array::from_fn(|index| {
                self.faces[index].as_ref().and_then(|face| face.tint_index)
            }),
        })
    }
}

/// Resolves a cuboid model's parent chain iteratively in two passes (child -> root
/// collection with cycle/depth checks, then root -> child inheritance merge).
///
/// Vanilla `ModelDiscovery.java:92-105` rejects cyclic parent chains.
pub(crate) fn resolve_cuboid_model(
    models: &HashMap<String, RawBlockModel>,
    model_id: &str,
) -> Option<ResolvedBlockModel> {
    let mut current_id = normalize_cuboid_model_id(model_id)?;
    let mut chain: Vec<&RawBlockModel> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut reaches_builtin_generated = false;
    let mut has_missing_parent = false;

    loop {
        if chain.len() >= MAX_MODEL_PARENT_DEPTH {
            return None;
        }
        if !seen.insert(current_id.clone()) {
            return None;
        }
        let Some(raw) = models.get(&current_id) else {
            if chain.is_empty() {
                return None;
            }
            // Vanilla `ModelDiscovery.java:44-50`: a missing parent resolves to
            // `missingModel` (which carries fallback cube geometry when no child
            // defines explicit `elements`).
            has_missing_parent = true;
            break;
        };
        chain.push(raw);
        let Some(parent_id) = raw.parent.as_deref().and_then(normalize_cuboid_model_id) else {
            break;
        };
        if parent_id == "minecraft:builtin/generated" {
            reaches_builtin_generated = true;
            break;
        }
        current_id = parent_id;
    }

    let mut resolved = ResolvedBlockModel::default();
    let mut active_elements: Option<&[RawBlockElement]> = None;

    for raw in chain.into_iter().rev() {
        for (key, value) in &raw.textures {
            if let Some(target) = value.as_slot_reference() {
                resolved
                    .textures
                    .insert(key.clone(), TextureSlotEntry::Reference(target.to_string()));
            } else if let Some(id) = value.texture_id() {
                resolved.textures.insert(
                    key.clone(),
                    TextureSlotEntry::Literal(ResolvedTextureReference {
                        id: id.to_string(),
                        force_translucent: value.force_translucent(),
                    }),
                );
            }
        }
        if let Some(ambient_occlusion) = raw.ambientocclusion {
            resolved.ambient_occlusion = Some(ambient_occlusion);
        }
        if let Some(gui_light) = raw.gui_light {
            resolved.gui_light = Some(gui_light);
        }
        if let Some(display) = &raw.display {
            for context in BlockModelDisplayContext::ALL {
                if let Some(transform) = display.transform(context) {
                    resolved.display_transforms.set(context, transform);
                }
            }
        }
        // Vanilla `ResolvedModel.java:71-82`: explicit `"elements": []` defines present empty
        // geometry and stops inheritance from parent models.
        if let Some(elements) = raw.elements.as_deref() {
            active_elements = Some(elements);
        }
    }

    if let Some(elements) = active_elements {
        resolved.shape = classify_model_shape(elements, &resolved.textures);
        for element in elements {
            for (face_name, face) in &element.faces {
                let Some(face_kind) = BlockModelFace::from_name(face_name) else {
                    continue;
                };
                let slot = &mut resolved.faces[face_kind.index()];
                if slot.is_none() {
                    *slot = Some(ResolvedModelFace {
                        texture: face.texture.clone(),
                        tint_index: face.tintindex,
                    });
                }
            }
        }
    }

    resolved.inherits_builtin_generated = reaches_builtin_generated && active_elements.is_none();
    resolved.has_explicit_empty_elements =
        active_elements.is_some_and(|elements| elements.is_empty());
    resolved.inherits_missing_parent_geometry = has_missing_parent && active_elements.is_none();
    Some(resolved)
}

/// Computes the effective element count of a model by walking its parent chain iteratively
/// without baking geometry. Returns 0 for missing, cyclic, or depth-exceeding chains.
pub(super) fn effective_model_element_count(
    models: &HashMap<String, RawBlockModel>,
    model_id: &str,
) -> usize {
    let Some(mut current_id) = normalize_cuboid_model_id(model_id) else {
        return 0;
    };
    let mut seen: HashSet<String> = HashSet::new();
    for _ in 0..MAX_MODEL_PARENT_DEPTH {
        if !seen.insert(current_id.clone()) {
            return 0;
        }
        let Some(raw) = models.get(&current_id) else {
            return 0;
        };
        if let Some(elements) = raw.elements.as_deref() {
            return elements.len();
        }
        let Some(parent_id) = raw.parent.as_deref().and_then(normalize_cuboid_model_id) else {
            return 0;
        };
        current_id = parent_id;
    }
    0
}

// Vanilla `TextureSlots.java:33-61, 102-159` and `Material.java:10-19`:
// Resolve a face's initial slot lookup (stripping leading `#` if present), then follow only
// `#`-prefixed slot references; literal sprite IDs are parsed directly and never re-looked up.
pub(super) fn resolve_texture_alias(
    textures: &BTreeMap<String, TextureSlotEntry>,
    texture: &str,
) -> Option<ResolvedTextureReference> {
    let slot = texture.strip_prefix('#').unwrap_or(texture);
    if let Some(entry) = textures.get(slot) {
        return resolve_slot_entry(textures, Some(slot), entry);
    }
    if texture.starts_with('#') {
        return None;
    }
    Some(ResolvedTextureReference {
        id: normalize_texture_id(texture)?,
        force_translucent: false,
    })
}

fn resolve_slot_entry<'a>(
    textures: &'a BTreeMap<String, TextureSlotEntry>,
    initial_slot: Option<&'a str>,
    mut current: &'a TextureSlotEntry,
) -> Option<ResolvedTextureReference> {
    let mut seen = HashSet::new();
    if let Some(slot) = initial_slot {
        seen.insert(slot);
    }
    loop {
        match current {
            TextureSlotEntry::Literal(literal) => {
                return Some(ResolvedTextureReference {
                    id: normalize_texture_id(&literal.id)?,
                    force_translucent: literal.force_translucent,
                });
            }
            TextureSlotEntry::Reference(target) => {
                if !seen.insert(target.as_str()) {
                    return None;
                }
                current = textures.get(target.as_str())?;
            }
        }
    }
}

pub(crate) fn normalize_cuboid_model_id(id: &str) -> Option<String> {
    ResourceLocation::parse(id)
        .ok()
        .map(|location| location.id())
}

fn normalize_texture_id(id: &str) -> Option<String> {
    ResourceLocation::parse(id)
        .ok()
        .map(|location| location.id())
}

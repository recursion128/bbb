use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::{
    resources::{PackResourceStack, ResourceLocation},
    roots::PackRoots,
};

const MAX_EQUIPMENT_ASSETS: u64 = 4_096;
const MAX_EQUIPMENT_LAYERS_PER_ASSET: usize = 64;
const MAX_TOTAL_EQUIPMENT_LAYERS: usize = 4_096;
const EQUIPMENT_ASSET_LOGICAL_BYTES: u64 = 128;
const EQUIPMENT_LAYER_LOGICAL_BYTES: u64 = 128;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawEquipmentAssetCatalog")]
pub struct EquipmentAssetCatalog {
    assets: BTreeMap<String, EquipmentAsset>,
    #[serde(skip)]
    sorted_ids: Vec<String>,
}

#[derive(Deserialize)]
struct RawEquipmentAssetCatalog {
    assets: BTreeMap<String, EquipmentAsset>,
}

impl From<RawEquipmentAssetCatalog> for EquipmentAssetCatalog {
    fn from(raw: RawEquipmentAssetCatalog) -> Self {
        let sorted_ids = raw.assets.keys().cloned().collect();
        Self {
            assets: raw.assets,
            sorted_ids,
        }
    }
}

impl EquipmentAssetCatalog {
    pub fn load(roots: &PackRoots) -> Result<Self> {
        Self::load_resource_stack(&roots.resource_stack())
    }

    pub fn load_resource_stack(stack: &PackResourceStack) -> Result<Self> {
        let resources = stack.list_resources("equipment", ".json")?;
        stack.admit_resource_collection_count(
            u64::try_from(resources.len()).context("equipment asset count overflow")?,
            MAX_EQUIPMENT_ASSETS,
            "equipment assets",
        )?;

        let mut assets = BTreeMap::new();
        let mut total_layers = 0usize;
        for resource in resources {
            let asset_id = equipment_asset_id_from_resource(&resource.location)?;
            // Vanilla `EquipmentAssetManager` (`SimpleJsonResourceReloadListener.java:68-76`)
            // skips individual malformed equipment definitions instead of aborting the catalog.
            let raw: RawEquipmentAsset =
                match stack.read_json_resource(&resource, "equipment asset") {
                    Ok(raw) => raw,
                    Err(err) => {
                        // Propagate budget exhaustion errors instead of treating them as malformed JSON.
                        stack.ensure_resource_data_admitted().map_err(|_| err)?;
                        continue;
                    }
                };
            let Ok(asset) = raw.into_asset() else {
                continue;
            };
            let asset_layers = asset.total_layer_count();
            total_layers = total_layers
                .checked_add(asset_layers)
                .ok_or_else(|| stack.reject_resource_data("equipment layer count overflow"))?;
            stack.admit_resource_collection_count(
                u64::try_from(total_layers).unwrap_or(u64::MAX),
                MAX_TOTAL_EQUIPMENT_LAYERS as u64,
                "equipment asset layers",
            )?;
            let derived_bytes = asset
                .layers
                .values()
                .flat_map(|list| list.iter())
                .try_fold(
                    EQUIPMENT_ASSET_LOGICAL_BYTES.saturating_add(asset_id.len() as u64),
                    |acc, layer| {
                        acc.checked_add(EQUIPMENT_LAYER_LOGICAL_BYTES)
                            .and_then(|v| v.checked_add(layer.texture.len() as u64))
                            .and_then(|v| v.checked_add(layer.texture_location.len() as u64))
                    },
                )
                .ok_or_else(|| {
                    stack.reject_resource_data("equipment asset metadata byte size overflow")
                })?;
            stack.reserve_derived_resource_bytes(derived_bytes, "equipment asset catalog")?;
            assets.insert(asset_id, asset);
        }
        if assets.len() > u32::MAX as usize {
            bail!("equipment asset catalog exceeds the u32 id address space");
        }
        let sorted_ids = assets.keys().cloned().collect();
        Ok(Self { assets, sorted_ids })
    }

    pub fn asset(&self, asset_id: &str) -> Option<&EquipmentAsset> {
        let asset_id = ResourceLocation::parse(asset_id).ok()?.id();
        self.assets.get(&asset_id)
    }

    /// Returns the generation-local compact id assigned by sorted resource id.
    pub fn asset_index(&self, asset_id: &str) -> Option<u32> {
        let asset_id = ResourceLocation::parse(asset_id).ok()?.id();
        self.sorted_ids
            .binary_search(&asset_id)
            .ok()
            .and_then(|index| u32::try_from(index).ok())
    }

    /// Resolves a compact id back to the normalized resource id and asset.
    pub fn indexed_asset(&self, index: u32) -> Option<(&str, &EquipmentAsset)> {
        let asset_id = self.sorted_ids.get(index as usize)?;
        self.assets
            .get(asset_id)
            .map(|asset| (asset_id.as_str(), asset))
    }

    /// Iterates assets in the exact order used for compact ids.
    pub fn indexed_assets(&self) -> impl ExactSizeIterator<Item = (u32, &str, &EquipmentAsset)> {
        self.assets
            .iter()
            .enumerate()
            .map(|(index, (asset_id, asset))| {
                (
                    u32::try_from(index)
                        .expect("equipment asset count was admitted below u32::MAX"),
                    asset_id.as_str(),
                    asset,
                )
            })
    }

    pub fn assets(&self) -> &BTreeMap<String, EquipmentAsset> {
        &self.assets
    }

    pub fn len(&self) -> usize {
        self.assets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquipmentAsset {
    pub layers: BTreeMap<EquipmentLayerType, Vec<EquipmentLayer>>,
}

impl EquipmentAsset {
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self> {
        let raw: RawEquipmentAsset = serde_json::from_slice(bytes)?;
        raw.into_asset()
    }

    pub fn layers(&self, layer_type: EquipmentLayerType) -> &[EquipmentLayer] {
        self.layers.get(&layer_type).map_or(&[], Vec::as_slice)
    }

    pub fn layer_type_count(&self) -> usize {
        self.layers.len()
    }

    fn total_layer_count(&self) -> usize {
        self.layers.values().map(Vec::len).sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EquipmentLayerType {
    Humanoid,
    HumanoidLeggings,
    HumanoidBaby,
    Wings,
    WolfBody,
    HorseBody,
    LlamaBody,
    PigSaddle,
    StriderSaddle,
    CamelSaddle,
    CamelHuskSaddle,
    HorseSaddle,
    DonkeySaddle,
    MuleSaddle,
    ZombieHorseSaddle,
    SkeletonHorseSaddle,
    HappyGhastBody,
    NautilusSaddle,
    NautilusBody,
}

impl EquipmentLayerType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Humanoid => "humanoid",
            Self::HumanoidLeggings => "humanoid_leggings",
            Self::HumanoidBaby => "humanoid_baby",
            Self::Wings => "wings",
            Self::WolfBody => "wolf_body",
            Self::HorseBody => "horse_body",
            Self::LlamaBody => "llama_body",
            Self::PigSaddle => "pig_saddle",
            Self::StriderSaddle => "strider_saddle",
            Self::CamelSaddle => "camel_saddle",
            Self::CamelHuskSaddle => "camel_husk_saddle",
            Self::HorseSaddle => "horse_saddle",
            Self::DonkeySaddle => "donkey_saddle",
            Self::MuleSaddle => "mule_saddle",
            Self::ZombieHorseSaddle => "zombie_horse_saddle",
            Self::SkeletonHorseSaddle => "skeleton_horse_saddle",
            Self::HappyGhastBody => "happy_ghast_body",
            Self::NautilusSaddle => "nautilus_saddle",
            Self::NautilusBody => "nautilus_body",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        Ok(match value {
            "humanoid" => Self::Humanoid,
            "humanoid_leggings" => Self::HumanoidLeggings,
            "humanoid_baby" => Self::HumanoidBaby,
            "wings" => Self::Wings,
            "wolf_body" => Self::WolfBody,
            "horse_body" => Self::HorseBody,
            "llama_body" => Self::LlamaBody,
            "pig_saddle" => Self::PigSaddle,
            "strider_saddle" => Self::StriderSaddle,
            "camel_saddle" => Self::CamelSaddle,
            "camel_husk_saddle" => Self::CamelHuskSaddle,
            "horse_saddle" => Self::HorseSaddle,
            "donkey_saddle" => Self::DonkeySaddle,
            "mule_saddle" => Self::MuleSaddle,
            "zombie_horse_saddle" => Self::ZombieHorseSaddle,
            "skeleton_horse_saddle" => Self::SkeletonHorseSaddle,
            "happy_ghast_body" => Self::HappyGhastBody,
            "nautilus_saddle" => Self::NautilusSaddle,
            "nautilus_body" => Self::NautilusBody,
            other => bail!("unsupported equipment layer type {other:?}"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquipmentLayer {
    pub texture: String,
    pub texture_location: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dyeable: Option<EquipmentDyeable>,
    pub use_player_texture: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquipmentDyeable {
    #[serde(
        default,
        deserialize_with = "deserialize_optional_rgb_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub color_when_undyed: Option<i32>,
}

// Vanilla `EquipmentClientInfo.java:70-75`, `ExtraCodecs.java:139` (`RGB_COLOR_CODEC`), and
// `ARGB.java:68-70, 209-211, 225-227` accept either a packed integer or `[r, g, b]` floats.
#[derive(Deserialize)]
#[serde(untagged)]
enum RawRgbColor {
    Int(i32),
    FloatRgb([f32; 3]),
}

impl RawRgbColor {
    fn into_argb(self) -> std::result::Result<i32, &'static str> {
        match self {
            Self::Int(value) => Ok(value),
            Self::FloatRgb([r, g, b]) => {
                if !r.is_finite() || !g.is_finite() || !b.is_finite() {
                    return Err("RGB color array components must be finite floats");
                }
                let channel = |value: f32| (((value * 255.0).floor() as i32) & 0xFF) as u32;
                let argb = (0xFF_u32 << 24) | (channel(r) << 16) | (channel(g) << 8) | channel(b);
                Ok(argb as i32)
            }
        }
    }
}

fn deserialize_optional_rgb_color<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<i32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<RawRgbColor>::deserialize(deserializer)?
        .map(|raw| raw.into_argb().map_err(serde::de::Error::custom))
        .transpose()
}

#[derive(Debug, Deserialize)]
struct RawEquipmentAsset {
    layers: BTreeMap<String, Vec<RawEquipmentLayer>>,
}

impl RawEquipmentAsset {
    fn into_asset(self) -> Result<EquipmentAsset> {
        if self.layers.is_empty() {
            bail!("equipment asset layers must not be empty");
        }

        let mut layers = BTreeMap::new();
        let mut total_layers = 0usize;
        for (layer_type, raw_layers) in self.layers {
            if raw_layers.is_empty() {
                bail!("equipment asset layer list for {layer_type:?} must not be empty");
            }
            total_layers = total_layers
                .checked_add(raw_layers.len())
                .ok_or_else(|| anyhow::anyhow!("equipment asset layer count overflow"))?;
            if total_layers > MAX_EQUIPMENT_LAYERS_PER_ASSET {
                bail!(
                    "equipment asset has {total_layers} layers, exceeding the {MAX_EQUIPMENT_LAYERS_PER_ASSET} layer limit"
                );
            }
            let layer_type = EquipmentLayerType::parse(&layer_type)?;
            let converted_layers = raw_layers
                .into_iter()
                .map(|layer| layer.into_layer(layer_type))
                .collect::<Result<Vec<_>>>()?;
            layers.insert(layer_type, converted_layers);
        }
        Ok(EquipmentAsset { layers })
    }
}

#[derive(Debug, Deserialize)]
struct RawEquipmentLayer {
    texture: String,
    #[serde(default)]
    dyeable: Option<EquipmentDyeable>,
    #[serde(default)]
    use_player_texture: bool,
}

impl RawEquipmentLayer {
    fn into_layer(self, layer_type: EquipmentLayerType) -> Result<EquipmentLayer> {
        let texture = ResourceLocation::parse(&self.texture)?;
        let texture_location = equipment_texture_location(layer_type, &texture)?;
        Ok(EquipmentLayer {
            texture: texture.id(),
            texture_location,
            dyeable: self.dyeable,
            use_player_texture: self.use_player_texture,
        })
    }
}

fn equipment_texture_location(
    layer_type: EquipmentLayerType,
    texture: &ResourceLocation,
) -> Result<String> {
    ResourceLocation::new(
        texture.namespace().to_string(),
        format!(
            "textures/entity/equipment/{}/{}.png",
            layer_type.as_str(),
            texture.path()
        ),
    )
    .map(|location| location.id())
}

fn equipment_asset_id_from_resource(location: &ResourceLocation) -> Result<String> {
    let path = location
        .path()
        .strip_prefix("equipment/")
        .and_then(|path| path.strip_suffix(".json"))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "equipment asset resource {} is outside equipment",
                location.id()
            )
        })?;
    ResourceLocation::new(location.namespace().to_string(), path.to_string()).map(|id| id.id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn equipment_asset_catalog_parses_dyeable_layers() {
        let root = unique_temp_dir("equipment-dyeable");
        write_json(
            &equipment_dir(&root).join("leather.json"),
            r#"{
              "layers": {
                "humanoid": [
                  {
                    "texture": "minecraft:leather",
                    "dyeable": {
                      "color_when_undyed": -6265536
                    }
                  },
                  {
                    "texture": "minecraft:leather_overlay"
                  }
                ],
                "humanoid_leggings": [
                  {
                    "texture": "minecraft:leather",
                    "dyeable": {}
                  }
                ]
              }
            }"#,
        );

        let catalog = PackRoots::from_root(&root)
            .unwrap()
            .load_equipment_asset_catalog()
            .unwrap();
        let leather = catalog.asset("leather").unwrap();

        assert_eq!(catalog.len(), 1);
        assert_eq!(leather.layer_type_count(), 2);
        assert_eq!(
            leather.layers(EquipmentLayerType::Humanoid),
            &[
                EquipmentLayer {
                    texture: "minecraft:leather".to_string(),
                    texture_location: "minecraft:textures/entity/equipment/humanoid/leather.png"
                        .to_string(),
                    dyeable: Some(EquipmentDyeable {
                        color_when_undyed: Some(-6265536),
                    }),
                    use_player_texture: false,
                },
                EquipmentLayer {
                    texture: "minecraft:leather_overlay".to_string(),
                    texture_location:
                        "minecraft:textures/entity/equipment/humanoid/leather_overlay.png"
                            .to_string(),
                    dyeable: None,
                    use_player_texture: false,
                },
            ]
        );
        assert_eq!(
            leather.layers(EquipmentLayerType::HumanoidLeggings)[0].dyeable,
            Some(EquipmentDyeable {
                color_when_undyed: None,
            })
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn equipment_asset_catalog_parses_use_player_texture_layer() {
        let root = unique_temp_dir("equipment-player-texture");
        write_json(
            &equipment_dir(&root).join("elytra.json"),
            r#"{
              "layers": {
                "wings": [
                  {
                    "texture": "minecraft:elytra",
                    "use_player_texture": true
                  }
                ]
              }
            }"#,
        );

        let catalog = PackRoots::from_root(&root)
            .unwrap()
            .load_equipment_asset_catalog()
            .unwrap();
        let layer = &catalog
            .asset("elytra")
            .unwrap()
            .layers(EquipmentLayerType::Wings)[0];

        assert_eq!(layer.texture, "minecraft:elytra");
        assert_eq!(
            layer.texture_location,
            "minecraft:textures/entity/equipment/wings/elytra.png"
        );
        assert!(layer.use_player_texture);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn equipment_asset_catalog_uses_resource_pack_precedence() {
        let root = unique_temp_dir("equipment-precedence");
        let pack = root.join("resource-pack");
        write_json(
            &equipment_dir(&root).join("iron.json"),
            r#"{
              "layers": {
                "humanoid": [
                  {
                    "texture": "minecraft:iron"
                  }
                ]
              }
            }"#,
        );
        write_json(
            &pack
                .join("assets")
                .join("minecraft")
                .join("equipment")
                .join("iron.json"),
            r#"{
              "layers": {
                "humanoid": [
                  {
                    "texture": "custom:iron_override"
                  }
                ],
                "humanoid_baby": [
                  {
                    "texture": "custom:iron_baby"
                  }
                ]
              }
            }"#,
        );

        let catalog = PackRoots::from_root(&root)
            .unwrap()
            .with_resource_pack_dirs([pack])
            .load_equipment_asset_catalog()
            .unwrap();
        let iron = catalog.asset("minecraft:iron").unwrap();

        assert_eq!(iron.layer_type_count(), 2);
        assert_eq!(
            iron.layers(EquipmentLayerType::Humanoid)[0].texture,
            "custom:iron_override"
        );
        assert_eq!(
            iron.layers(EquipmentLayerType::HumanoidBaby)[0].texture_location,
            "custom:textures/entity/equipment/humanoid_baby/iron_baby.png"
        );
        assert_eq!(catalog.asset_index("iron"), Some(0));
        assert_eq!(
            catalog.indexed_asset(0).map(|(asset_id, _)| asset_id),
            Some("minecraft:iron")
        );
        assert_eq!(catalog.indexed_asset(1), None);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn equipment_asset_rejects_empty_or_unknown_layer_shapes() {
        let err = EquipmentAsset::from_json_bytes(br#"{ "layers": {} }"#).unwrap_err();
        assert!(err
            .to_string()
            .contains("equipment asset layers must not be empty"));

        let err = EquipmentAsset::from_json_bytes(
            br#"{
              "layers": {
                "humanoid": []
              }
            }"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("must not be empty"));

        let err = EquipmentAsset::from_json_bytes(
            br#"{
              "layers": {
                "unknown": [
                  {
                    "texture": "minecraft:test"
                  }
                ]
              }
            }"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("unsupported equipment layer type"));
    }

    #[test]
    fn equipment_asset_catalog_enforces_layer_caps_charges_budget_and_binary_searches_indices() {
        let too_many_layers: Vec<_> = (0..=MAX_EQUIPMENT_LAYERS_PER_ASSET)
            .map(|i| serde_json::json!({ "texture": format!("minecraft:layer_{i}") }))
            .collect();
        let err = EquipmentAsset::from_json_bytes(
            serde_json::to_string(&serde_json::json!({
                "layers": { "humanoid": too_many_layers }
            }))
            .unwrap()
            .as_bytes(),
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("layer limit"), "{err:#}");

        // Total layers across assets capped at MAX_TOTAL_EQUIPMENT_LAYERS (65 assets * 64 = 4160 > 4096).
        let root = unique_temp_dir("equipment-total-layer-cap");
        let max_per_asset: Vec<_> = (0..MAX_EQUIPMENT_LAYERS_PER_ASSET)
            .map(|i| serde_json::json!({ "texture": format!("minecraft:l_{i}") }))
            .collect();
        let asset_json = serde_json::to_string(&serde_json::json!({
            "layers": { "humanoid": max_per_asset }
        }))
        .unwrap();
        for idx in 0..65 {
            write_json(
                &equipment_dir(&root).join(format!("armor_{idx:03}.json")),
                &asset_json,
            );
        }
        let roots = PackRoots::from_root(&root).unwrap();
        let err = roots.load_equipment_asset_catalog().unwrap_err();
        assert!(
            format!("{err:#}").contains("equipment asset layers"),
            "{err:#}"
        );
        assert!(roots.ensure_resource_data_admitted().is_err());
        std::fs::remove_dir_all(&root).unwrap();

        // Serde round-trip preserves sorted binary-search indices and budget charging.
        let root = unique_temp_dir("equipment-index-roundtrip");
        for name in ["zeta", "alpha", "middle"] {
            write_json(
                &equipment_dir(&root).join(format!("{name}.json")),
                &format!(r#"{{"layers":{{"humanoid":[{{"texture":"minecraft:{name}"}}]}}}}"#),
            );
        }
        let roots = PackRoots::from_root(&root).unwrap();
        let catalog = roots.load_equipment_asset_catalog().unwrap();
        assert!(
            roots
                .resource_data_memory_observation()
                .derived_logical_bytes
                > 0
        );
        let roundtrip: EquipmentAssetCatalog =
            serde_json::from_str(&serde_json::to_string(&catalog).unwrap()).unwrap();
        assert_eq!(roundtrip.asset_index("minecraft:alpha"), Some(0));
        assert_eq!(roundtrip.asset_index("middle"), Some(1));
        assert_eq!(roundtrip.asset_index("minecraft:zeta"), Some(2));
        assert_eq!(
            roundtrip.indexed_asset(1).map(|(id, _)| id),
            Some("minecraft:middle")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn equipment_assets_decode_rgb_float_arrays_and_isolate_malformed_files() {
        let root = unique_temp_dir("equipment-rgb-and-isolation");
        write_json(
            &equipment_dir(&root).join("custom_dye.json"),
            r#"{
              "layers": {
                "humanoid": [
                  {
                    "texture": "minecraft:leather",
                    "dyeable": { "color_when_undyed": [1.0, 0.0, 0.0] }
                  }
                ]
              }
            }"#,
        );
        write_json(
            &equipment_dir(&root).join("broken.json"),
            r#"{ "layers": {} }"#,
        );
        write_json(
            &equipment_dir(&root).join("corrupt.json"),
            r#"{ not valid json"#,
        );

        let catalog = PackRoots::from_root(&root)
            .unwrap()
            .load_equipment_asset_catalog()
            .unwrap();
        assert_eq!(catalog.len(), 1);
        let custom = catalog.asset("minecraft:custom_dye").unwrap();
        assert_eq!(
            custom.layers(EquipmentLayerType::Humanoid)[0].dyeable,
            Some(EquipmentDyeable {
                color_when_undyed: Some(0xFFFF_0000_u32 as i32),
            })
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires local vanilla 26.1 sources"]
    fn loads_local_vanilla_equipment_asset_catalog() {
        let catalog = PackRoots::from_environment()
            .unwrap()
            .load_equipment_asset_catalog()
            .unwrap();
        assert_eq!(catalog.len(), 45);

        let leather = catalog.asset("minecraft:leather").unwrap();
        assert_eq!(leather.layer_type_count(), 4);
        assert_eq!(
            leather.layers(EquipmentLayerType::Humanoid)[0].dyeable,
            Some(EquipmentDyeable {
                color_when_undyed: Some(-6265536),
            })
        );

        let elytra = catalog.asset("minecraft:elytra").unwrap();
        assert!(elytra.layers(EquipmentLayerType::Wings)[0].use_player_texture);

        let armadillo = catalog.asset("minecraft:armadillo_scute").unwrap();
        assert_eq!(
            armadillo.layers(EquipmentLayerType::WolfBody)[1].dyeable,
            Some(EquipmentDyeable {
                color_when_undyed: None,
            })
        );
    }

    fn equipment_dir(root: &Path) -> PathBuf {
        root.join("sources")
            .join(crate::MC_VERSION)
            .join("assets")
            .join("minecraft")
            .join("equipment")
    }

    fn write_json(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("bbb-client-assets-{label}-{nanos}"))
    }
}

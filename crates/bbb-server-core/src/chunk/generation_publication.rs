//! `Level.registryAccess()` as generation reaches it.
//!
//! Vanilla hands the same provider to every block-entity seam a generating
//! level runs: `StructureTemplate.placeInWorld` loads a template's block
//! entities through `level.registryAccess()` (`StructureTemplate.java:305-306`),
//! its writer takes one through `TagValueOutput.createWithContext` (`:118`),
//! and `ProtoChunk.getBlockEntityNbtForSaving` is handed one outright
//! (`ProtoChunk.java:277-279`).
//!
//! The publication those three read belongs to the world, which sits above the
//! generation crates, so generation cannot reach up for it: the owner that
//! builds a level pushes it down, and a generator handed none reads the way it
//! always did.

use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

use bbb_protocol::normalize_resource_location;
use bbb_registry_codec::PersistentItemStackHolderResolver;
use bbb_server_datapack::registry_data_loader::DatapackLoadLimits;
use bbb_server_datapack::structure_template::{
    parse_structure_template_with_content_registry, StructureTemplate,
};

/// One generating level's registry publication and optional world-saved
/// structure template directory (`StructureTemplateManager.java:69-80`).
#[derive(Clone)]
pub struct GenerationItemPublication {
    resolver: Arc<dyn PersistentItemStackHolderResolver + Send + Sync>,
    generated_structure_directory: Option<PathBuf>,
}

impl std::fmt::Debug for GenerationItemPublication {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GenerationItemPublication")
            .finish_non_exhaustive()
    }
}

impl GenerationItemPublication {
    #[must_use]
    pub fn new(resolver: Arc<dyn PersistentItemStackHolderResolver + Send + Sync>) -> Self {
        Self {
            resolver,
            generated_structure_directory: None,
        }
    }

    #[must_use]
    pub fn with_generated_structure_directory(mut self, directory: Option<PathBuf>) -> Self {
        self.generated_structure_directory = directory;
        self
    }

    pub(crate) fn resolver(&self) -> &dyn PersistentItemStackHolderResolver {
        self.resolver.as_ref()
    }

    /// Reads a world-saved structure template from `generated/<ns>/structure/<path>.nbt`
    /// so natural worldgen honors the same generated-before-datapack precedence as
    /// `StructureTemplateManager` (`StructureTemplateManager.java:69-79`).
    pub(crate) fn load_generated_structure_template(&self, id: &str) -> Option<StructureTemplate> {
        let directory = self.generated_structure_directory.as_ref()?;
        let normalized = normalize_resource_location(id.to_owned()).ok()?;
        let (namespace, path) = normalized.split_once(':')?;
        if path
            .split('/')
            .any(|component| matches!(component, "" | "." | ".."))
        {
            return None;
        }
        let path = directory
            .join(namespace)
            .join("structure")
            .join(format!("{path}.nbt"));
        let file = File::open(&path).ok()?;
        let limit = DatapackLoadLimits::default().max_element_bytes;
        let mut bytes = Vec::new();
        if let Err(error) = file.take(limit as u64 + 1).read_to_end(&mut bytes) {
            tracing::warn!(template = normalized, path = %path.display(), %error, "could not read generated structure template");
            return None;
        }
        if bytes.len() > limit {
            tracing::warn!(template = normalized, path = %path.display(), "generated structure template exceeds load limit");
            return None;
        }
        match parse_structure_template_with_content_registry(
            &bytes,
            self.resolver.content_registry(),
        ) {
            Ok(template) => Some(template),
            Err(error) => {
                tracing::warn!(template = normalized, path = %path.display(), %error, "could not load generated structure template");
                None
            }
        }
    }
}

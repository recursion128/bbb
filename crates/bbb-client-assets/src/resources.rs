use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{bail, Context, Result};
use bbb_registry_codec::pack_filter::{IdentifierPatternSource, ResourceFilter};
use serde::{de::DeserializeOwned, Deserialize};
use sha1::{Digest, Sha1};

use crate::{
    asset_index::{IndexedAsset, VanillaAssetIndex},
    image::{
        PngDecodeBudget, ResourceImageGenerationBudget, ResourceImageMemoryObservation,
        MAX_RESOURCE_IMAGE_GENERATION_RGBA_BYTES,
    },
    resource_budget::{
        ResourceDataGenerationBudget, ResourceDataMemoryObservation, ResourceListingAdmission,
        MAX_RESOURCE_DATA_GENERATION_LOGICAL_BYTES,
    },
    server_pack::{RawMajorFormatRange, RawPackFormat, ServerPackFormat},
    zip_pack::{ZipEntrySource, ZipPackResources},
    ClientPackSource, ResourceJsonValue, SelectedClientPack,
};

const MAX_PACK_FILTER_RULES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceLocation {
    namespace: String,
    path: String,
}

impl ResourceLocation {
    pub fn parse(value: &str) -> Result<Self> {
        // Matches Vanilla `Identifier.bySeparator`: a leading colon defaults to `minecraft`.
        let (namespace, path) = match value.split_once(':') {
            Some(("", path)) => ("minecraft", path),
            Some((namespace, path)) => (namespace, path),
            None => ("minecraft", value),
        };
        Self::new(namespace, path)
    }

    pub fn new(namespace: impl Into<String>, path: impl Into<String>) -> Result<Self> {
        let namespace = namespace.into();
        let path = path.into();
        validate_resource_namespace(&namespace)?;
        validate_resource_path(&path)?;
        Ok(Self { namespace, path })
    }

    pub fn id(&self) -> String {
        format!("{}:{}", self.namespace, self.path)
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub(crate) fn with_suffix(&self, suffix: &str) -> Result<Self> {
        let path = format!("{}{}", self.path, suffix);
        Self::new(self.namespace.clone(), path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackResource {
    pub pack_id: String,
    pub location: ResourceLocation,
    pub path: PathBuf,
    pub metadata_path: Option<PathBuf>,
    pub integrity: Option<ResourceIntegrity>,
    pub metadata_integrity: Option<ResourceIntegrity>,
    archive_source: Option<ZipEntrySource>,
    metadata_archive_source: Option<ZipEntrySource>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackRootResource {
    pub pack_id: String,
    pub path: PathBuf,
    pub integrity: Option<ResourceIntegrity>,
    archive_source: Option<ZipEntrySource>,
}

impl PackResource {
    pub fn materialized_path(&self) -> Result<&Path> {
        match &self.archive_source {
            Some(source) => source.materialize(),
            None => Ok(&self.path),
        }
    }

    pub fn materialized_metadata_path(&self) -> Result<Option<&Path>> {
        match &self.metadata_archive_source {
            Some(source) => source.materialize().map(Some),
            None => Ok(self.metadata_path.as_deref()),
        }
    }

    pub fn has_metadata(&self) -> bool {
        self.metadata_archive_source.is_some()
            || self
                .metadata_path
                .as_deref()
                .is_some_and(resource_file_exists)
    }

    pub fn is_archive_backed(&self) -> bool {
        self.archive_source.is_some()
    }

    pub fn read_bounded_bytes(&self, max_bytes: u64, label: &str) -> Result<Vec<u8>> {
        match &self.archive_source {
            Some(source) => source.read_bounded(max_bytes, label, &self.path),
            None => read_bounded_resource_file(&self.path, max_bytes, label),
        }
    }

    pub(crate) fn archive_source(&self) -> Option<&ZipEntrySource> {
        self.archive_source.as_ref()
    }

    pub(crate) fn metadata_archive_source(&self) -> Option<&ZipEntrySource> {
        self.metadata_archive_source.as_ref()
    }
}

impl PackRootResource {
    pub fn materialized_path(&self) -> Result<&Path> {
        match &self.archive_source {
            Some(source) => source.materialize(),
            None => Ok(&self.path),
        }
    }

    pub(crate) fn archive_source(&self) -> Option<&ZipEntrySource> {
        self.archive_source.as_ref()
    }
}

fn resource_file_exists(path: &Path) -> bool {
    if crate::virtual_store::is_virtual_path(path) {
        crate::virtual_store::has_virtual_file(path)
    } else {
        path.is_file()
    }
}

fn read_bounded_resource_file(path: &Path, max_bytes: u64, label: &str) -> Result<Vec<u8>> {
    use std::io::Read;
    let (file, size) = crate::virtual_store::open_resource_file(path)
        .with_context(|| format!("open {label} {}", path.display()))?;
    if size > max_bytes {
        bail!(
            "{label} {} is {size} bytes, exceeding the {max_bytes} byte limit",
            path.display()
        );
    }
    let capacity = usize::try_from(size.min(64 * 1024)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(capacity);
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read {label} {}", path.display()))?;
    if bytes.len() as u64 > max_bytes {
        bail!(
            "{label} {} grew past the {max_bytes} byte limit",
            path.display()
        );
    }
    Ok(bytes)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ResourceIntegrity {
    pub size: u64,
    pub sha1: String,
}

impl ResourceIntegrity {
    pub fn verify(&self, path: &Path, label: &str) -> Result<()> {
        let (file, actual_size) = crate::virtual_store::open_resource_file(path)
            .with_context(|| format!("open {label} {}", path.display()))?;
        if actual_size != self.size {
            bail!(
                "{label} {} has size {actual_size}, expected {}",
                path.display(),
                self.size
            );
        }
        let maximum = self
            .size
            .checked_add(1)
            .context("resource integrity read limit overflow")?;
        let mut reader = std::io::Read::take(file, maximum);
        let mut sha1 = Sha1::new();
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let count = std::io::Read::read(&mut reader, &mut buffer)
                .with_context(|| format!("hash {label}"))?;
            if count == 0 {
                break;
            }
            sha1.update(&buffer[..count]);
        }
        let actual_sha1 = crate::hex_lower(&sha1.finalize());
        if actual_sha1 != self.sha1 {
            bail!(
                "{label} {} has SHA-1 {actual_sha1}, expected {}",
                path.display(),
                self.sha1
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct PackResourceStack {
    roots: Arc<Vec<PathBuf>>,
    entries: Arc<Vec<PackEntry>>,
    start: usize,
    image_budget: Arc<ResourceImageGenerationBudget>,
    data_budget: Arc<ResourceDataGenerationBudget>,
}

impl PackResourceStack {
    pub fn from_roots(roots: impl IntoIterator<Item = impl Into<PathBuf>>) -> Self {
        let roots = roots.into_iter().map(Into::into).collect::<Vec<_>>();
        let image_budget =
            ResourceImageGenerationBudget::new(MAX_RESOURCE_IMAGE_GENERATION_RGBA_BYTES);
        let data_budget =
            ResourceDataGenerationBudget::new(MAX_RESOURCE_DATA_GENERATION_LOGICAL_BYTES);
        let pack_ids = (0..roots.len())
            .map(|index| format!("unmanaged/{index}"))
            .collect::<Vec<_>>();
        let entries = roots
            .iter()
            .cloned()
            .zip(pack_ids)
            .map(|(root, pack_id)| {
                PackEntry::new_unmanaged(pack_id, root, Arc::clone(&data_budget))
            })
            .collect();
        Self::from_parts(roots, entries, image_budget, data_budget)
    }

    pub(crate) fn from_roots_with_budgets(
        roots: impl IntoIterator<Item = impl Into<PathBuf>>,
        image_budget: Arc<ResourceImageGenerationBudget>,
        data_budget: Arc<ResourceDataGenerationBudget>,
    ) -> Self {
        let roots = roots.into_iter().map(Into::into).collect::<Vec<_>>();
        let pack_ids = (0..roots.len())
            .map(|index| format!("unmanaged/{index}"))
            .collect::<Vec<_>>();
        let entries = roots
            .iter()
            .cloned()
            .zip(pack_ids)
            .map(|(root, pack_id)| {
                PackEntry::new_unmanaged(pack_id, root, Arc::clone(&data_budget))
            })
            .collect();
        Self::from_parts(roots, entries, image_budget, data_budget)
    }

    pub(crate) fn from_roots_with_data_budget(
        roots: impl IntoIterator<Item = impl Into<PathBuf>>,
        data_budget: Arc<ResourceDataGenerationBudget>,
    ) -> Self {
        Self::from_roots_with_budgets(
            roots,
            ResourceImageGenerationBudget::new(MAX_RESOURCE_IMAGE_GENERATION_RGBA_BYTES),
            data_budget,
        )
    }

    fn from_parts(
        roots: Vec<PathBuf>,
        entries: Vec<PackEntry>,
        image_budget: Arc<ResourceImageGenerationBudget>,
        data_budget: Arc<ResourceDataGenerationBudget>,
    ) -> Self {
        Self {
            roots: Arc::new(roots),
            entries: Arc::new(entries),
            start: 0,
            image_budget,
            data_budget,
        }
    }

    pub fn prepare_selected_client_packs(packs: &[SelectedClientPack]) -> Result<Self> {
        Self::prepare_selected_client_packs_with_budgets(
            packs,
            ResourceImageGenerationBudget::new(MAX_RESOURCE_IMAGE_GENERATION_RGBA_BYTES),
            ResourceDataGenerationBudget::new(MAX_RESOURCE_DATA_GENERATION_LOGICAL_BYTES),
        )
    }

    pub(crate) fn prepare_selected_client_packs_with_budgets(
        packs: &[SelectedClientPack],
        image_budget: Arc<ResourceImageGenerationBudget>,
        data_budget: Arc<ResourceDataGenerationBudget>,
    ) -> Result<Self> {
        let roots = packs
            .iter()
            .map(|pack| pack.root.clone())
            .collect::<Vec<_>>();
        let entries = packs
            .iter()
            .map(|pack| {
                PackEntry::prepare(pack, Arc::clone(&data_budget))
                    .with_context(|| format!("prepare selected client pack {}", pack.id))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self::from_parts(roots, entries, image_budget, data_budget))
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots[self.start..]
    }

    pub(crate) fn single_image_png_decode_budget(&self) -> PngDecodeBudget {
        PngDecodeBudget::single_image_in(Arc::clone(&self.image_budget))
    }

    pub(crate) fn atlas_png_decode_budget(&self) -> PngDecodeBudget {
        PngDecodeBudget::atlas_in(Arc::clone(&self.image_budget))
    }

    pub(crate) fn image_budget(&self) -> Arc<ResourceImageGenerationBudget> {
        Arc::clone(&self.image_budget)
    }

    pub(crate) fn data_budget(&self) -> Arc<ResourceDataGenerationBudget> {
        Arc::clone(&self.data_budget)
    }

    pub fn reserve_image_bytes(&self, rgba_bytes: u64, label: &str) -> Result<()> {
        self.image_budget.reserve(rgba_bytes, label)
    }

    pub fn resource_image_memory_observation(&self) -> ResourceImageMemoryObservation {
        self.image_budget.observation()
    }

    pub fn resource_data_memory_observation(&self) -> ResourceDataMemoryObservation {
        self.data_budget.observation()
    }

    pub fn read_json_resource<T: DeserializeOwned>(
        &self,
        resource: &PackResource,
        label: &str,
    ) -> Result<T> {
        self.validate_resource(resource, label)?;
        match &resource.archive_source {
            Some(source) => source.with_entry(|entry| {
                let size = entry.size();
                self.data_budget
                    .read_json_from_reader(entry, size, &resource.path, label)
            }),
            None => self.read_json_file(&resource.path, label),
        }
    }

    pub fn read_json_value_resource(
        &self,
        resource: &PackResource,
        label: &str,
    ) -> Result<serde_json::Value> {
        self.validate_resource(resource, label)?;
        match &resource.archive_source {
            Some(source) => source.with_entry(|entry| {
                let size = entry.size();
                self.data_budget
                    .read_json_bytes_and_value_from_reader(entry, size, &resource.path, label)
                    .map(|(_, value)| value)
            }),
            None => self.read_json_value_file(&resource.path, label),
        }
    }

    pub fn read_resource_json(
        &self,
        resource: &PackResource,
        label: &str,
    ) -> Result<ResourceJsonValue> {
        self.read_resource_json_bytes_and_value_from_resource(resource, label)
            .map(|(_, value)| value)
    }

    pub(crate) fn read_resource_json_bytes_and_value_from_resource(
        &self,
        resource: &PackResource,
        label: &str,
    ) -> Result<(Vec<u8>, ResourceJsonValue)> {
        self.validate_resource(resource, label)?;
        match &resource.archive_source {
            Some(source) => source.with_entry(|entry| {
                let size = entry.size();
                self.data_budget
                    .read_resource_json_bytes_and_value_from_reader(
                        entry,
                        size,
                        &resource.path,
                        label,
                    )
            }),
            None => self
                .data_budget
                .read_resource_json_bytes_and_value(&resource.path, label),
        }
    }

    pub fn read_json_file<T: DeserializeOwned>(&self, path: &Path, label: &str) -> Result<T> {
        self.data_budget.read_json(path, label)
    }

    pub fn read_json_value_file(&self, path: &Path, label: &str) -> Result<serde_json::Value> {
        self.data_budget.read_json_value(path, label)
    }

    pub fn read_text_resource(&self, resource: &PackResource, label: &str) -> Result<String> {
        self.validate_resource(resource, label)?;
        match &resource.archive_source {
            Some(source) => source.with_entry(|entry| {
                let size = entry.size();
                self.data_budget
                    .read_text_from_reader(entry, size, &resource.path, label)
            }),
            None => self.read_text_file(&resource.path, label),
        }
    }

    pub fn validate_resource(&self, resource: &PackResource, label: &str) -> Result<()> {
        if let Some(integrity) = &resource.integrity {
            let path = match &resource.archive_source {
                Some(source) => source.materialize()?,
                None => &resource.path,
            };
            integrity.verify(path, label)?;
        }
        Ok(())
    }

    pub fn validate_resource_metadata(&self, resource: &PackResource, label: &str) -> Result<()> {
        if let Some(integrity) = &resource.metadata_integrity {
            let path = match &resource.metadata_archive_source {
                Some(source) => Some(source.materialize()?),
                None => resource.metadata_path.as_deref(),
            };
            if let Some(path) = path {
                integrity.verify(path, label)?;
            }
        }
        Ok(())
    }

    pub fn root_resource_stack(&self, path: &str) -> Result<Vec<PackRootResource>> {
        validate_resource_path(path)?;
        Ok(self
            .pack_entries()
            .iter()
            .filter_map(|pack| pack.root_resource(path))
            .collect())
    }

    pub fn read_json_root_resource<T: DeserializeOwned>(
        &self,
        resource: &PackRootResource,
        label: &str,
    ) -> Result<T> {
        if let Some(integrity) = &resource.integrity {
            let path = match &resource.archive_source {
                Some(source) => source.materialize()?,
                None => &resource.path,
            };
            integrity.verify(path, label)?;
        }
        match &resource.archive_source {
            Some(source) => source.with_entry(|entry| {
                let size = entry.size();
                self.data_budget
                    .read_json_from_reader(entry, size, &resource.path, label)
            }),
            None => self.read_json_file(&resource.path, label),
        }
    }

    pub(crate) fn read_optional_root_binary(
        &self,
        resource: &PackRootResource,
        maximum: u64,
        label: &str,
    ) -> Result<Vec<u8>> {
        if let Some(integrity) = &resource.integrity {
            let path = match &resource.archive_source {
                Some(source) => source.materialize()?,
                None => &resource.path,
            };
            integrity.verify(path, label)?;
        }
        match &resource.archive_source {
            Some(source) => source.with_entry(|entry| {
                let size = entry.size();
                self.data_budget.read_optional_binary_from_reader(
                    entry,
                    size,
                    &resource.path,
                    maximum,
                    label,
                )
            }),
            None => self
                .data_budget
                .read_optional_binary(&resource.path, maximum, label),
        }
    }

    pub fn vanilla_asset_index_observation(&self) -> Option<crate::VanillaAssetIndexObservation> {
        self.pack_entries().iter().find_map(|pack| {
            pack.indexed_assets
                .as_ref()
                .map(|index| index.observation())
        })
    }

    pub fn read_text_file(&self, path: &Path, label: &str) -> Result<String> {
        self.data_budget.read_text(path, label)
    }

    pub fn reserve_derived_resource_bytes(&self, logical_bytes: u64, label: &str) -> Result<()> {
        self.data_budget.reserve_derived(logical_bytes, label)
    }

    pub fn admit_resource_collection_count(
        &self,
        count: u64,
        maximum: u64,
        label: &str,
    ) -> Result<()> {
        if count > maximum {
            return Err(self.data_budget.reject(format!(
                "resource collection {label} has {count} entries, exceeding the {maximum} entry limit"
            )));
        }
        Ok(())
    }

    pub fn ensure_resource_data_admitted(&self) -> Result<()> {
        self.data_budget.ensure_admitted()
    }

    pub(crate) fn reject_resource_data(&self, message: impl Into<String>) -> anyhow::Error {
        self.data_budget.reject(message)
    }

    pub fn namespaces(&self) -> Result<Vec<String>> {
        self.namespaces_in("assets")
    }

    pub fn data_namespaces(&self) -> Result<Vec<String>> {
        self.namespaces_in("data")
    }

    fn namespaces_in(&self, domain: &str) -> Result<Vec<String>> {
        let mut namespaces = BTreeMap::new();
        let mut admission = ResourceListingAdmission::new(Arc::clone(&self.data_budget));
        for pack in self.pack_entries() {
            if !pack.allows_domain(domain) {
                continue;
            }
            if pack.vanilla_namespaces {
                for namespace in ["minecraft", "realms"] {
                    if !namespaces.contains_key(namespace) {
                        admission.admit(namespace, &format!("{domain} namespaces"))?;
                    }
                    namespaces.insert(namespace.to_string(), namespace.to_string());
                }
            }
            for content_root in pack.content_roots(domain) {
                let domain_root = content_root.join(domain);
                if !domain_root.is_dir() {
                    continue;
                }
                for entry in std::fs::read_dir(&domain_root)
                    .with_context(|| format!("read {domain} directory {}", domain_root.display()))?
                {
                    let entry = entry.with_context(|| {
                        format!("read {domain} entry in {}", domain_root.display())
                    })?;
                    let path = entry.path();
                    if !entry
                        .file_type()
                        .with_context(|| format!("read file type {}", path.display()))?
                        .is_dir()
                    {
                        continue;
                    }
                    let namespace = entry
                        .file_name()
                        .into_string()
                        .map_err(|name| anyhow::anyhow!("non-utf8 {domain} namespace {name:?}"))?;
                    if validate_resource_namespace(&namespace).is_err() {
                        continue;
                    }
                    if !namespaces.contains_key(&namespace) {
                        admission.admit(&namespace, &format!("{domain} namespaces"))?;
                    }
                    namespaces.insert(namespace.clone(), namespace);
                }
            }
            if let Some(archive) = &pack.archive_content {
                for prefix in archive.content_prefixes(domain) {
                    let type_prefix = add_archive_prefix(prefix, &format!("{domain}/"));
                    for namespace in archive.resources.namespaces_under(&type_prefix) {
                        if validate_resource_namespace(&namespace).is_err() {
                            continue;
                        }
                        if !namespaces.contains_key(&namespace) {
                            admission.admit(&namespace, &format!("{domain} namespaces"))?;
                        }
                        namespaces.insert(namespace.clone(), namespace);
                    }
                }
            }
        }
        Ok(namespaces.into_values().collect())
    }

    pub fn get_resource(&self, location: &ResourceLocation) -> Option<PackResource> {
        self.get_resource_in("assets", location)
    }

    pub fn get_data_resource(&self, location: &ResourceLocation) -> Option<PackResource> {
        self.get_resource_in("data", location)
    }

    fn get_resource_in(&self, domain: &str, location: &ResourceLocation) -> Option<PackResource> {
        let pack_entries = self.pack_entries();
        for (pack_index, pack) in pack_entries.iter().enumerate().rev() {
            if !pack.allows_domain(domain) {
                continue;
            }
            if let Some(mut resource) = pack.get_resource(domain, location) {
                if let Some(metadata) =
                    metadata_for_resource(domain, location, pack_entries, pack_index)
                {
                    resource.metadata_path = Some(metadata.path);
                    resource.metadata_integrity = metadata.integrity;
                    resource.metadata_archive_source = metadata.archive_source;
                }
                return Some(resource);
            }
            if pack.is_filtered(location) {
                return None;
            }
        }
        None
    }

    pub fn get_resource_stack(&self, location: &ResourceLocation) -> Vec<PackResource> {
        self.get_resource_stack_in("assets", location)
    }

    pub fn get_data_resource_stack(&self, location: &ResourceLocation) -> Vec<PackResource> {
        self.get_resource_stack_in("data", location)
    }

    fn get_resource_stack_in(
        &self,
        domain: &str,
        location: &ResourceLocation,
    ) -> Vec<PackResource> {
        let metadata_location = metadata_location(location).ok();
        let mut resources = Vec::new();
        let mut filter_metadata = false;
        for pack in self.pack_entries().iter().rev() {
            if !pack.allows_domain(domain) {
                continue;
            }
            if let Some(mut resource) = pack.get_resource(domain, location) {
                if !filter_metadata {
                    if let Some(metadata) = metadata_location
                        .as_ref()
                        .and_then(|location| pack.resource_file(domain, location))
                    {
                        resource.metadata_path = Some(metadata.path);
                        resource.metadata_integrity = metadata.integrity;
                        resource.metadata_archive_source = metadata.archive_source;
                    }
                }
                resources.push(resource);
            }
            if pack.is_filtered(location) {
                break;
            }
            if metadata_location
                .as_ref()
                .is_some_and(|location| pack.is_filtered(location))
            {
                filter_metadata = true;
            }
        }
        resources.reverse();
        resources
    }

    pub fn list_resources(&self, path_prefix: &str, extension: &str) -> Result<Vec<PackResource>> {
        self.list_resources_in("assets", path_prefix, extension)
    }

    pub fn list_resource_stacks(
        &self,
        path_prefix: &str,
        extension: &str,
    ) -> Result<BTreeMap<ResourceLocation, Vec<PackResource>>> {
        self.list_resource_stacks_in("assets", path_prefix, extension)
    }

    pub fn list_data_resources(
        &self,
        path_prefix: &str,
        extension: &str,
    ) -> Result<Vec<PackResource>> {
        self.list_resources_in("data", path_prefix, extension)
    }

    fn list_resources_in(
        &self,
        domain: &str,
        path_prefix: &str,
        extension: &str,
    ) -> Result<Vec<PackResource>> {
        validate_resource_path_prefix(path_prefix)?;
        let pack_entries = self.pack_entries();
        let mut resources: BTreeMap<ResourceLocation, (usize, PackResource)> = BTreeMap::new();
        let mut admission = ResourceListingAdmission::new(Arc::clone(&self.data_budget));
        for (pack_index, pack) in pack_entries.iter().enumerate() {
            if !pack.allows_domain(domain) {
                continue;
            }
            if let Some(filter) = &pack.filter {
                resources.retain(|location, _| {
                    !filter.is_path_blocked(location.namespace(), location.path())
                });
            }
            for (location, resource) in
                pack.list_resources(domain, path_prefix, extension, &mut admission)?
            {
                resources.insert(location, (pack_index, resource));
            }
        }
        Ok(resources
            .into_iter()
            .map(|(location, (pack_index, mut resource))| {
                if let Some(metadata) =
                    metadata_for_resource(domain, &location, pack_entries, pack_index)
                {
                    resource.metadata_path = Some(metadata.path);
                    resource.metadata_integrity = metadata.integrity;
                    resource.metadata_archive_source = metadata.archive_source;
                }
                resource
            })
            .collect())
    }

    pub fn list_data_resource_stacks(
        &self,
        path_prefix: &str,
        extension: &str,
    ) -> Result<BTreeMap<ResourceLocation, Vec<PackResource>>> {
        self.list_resource_stacks_in("data", path_prefix, extension)
    }

    fn list_resource_stacks_in(
        &self,
        domain: &str,
        path_prefix: &str,
        extension: &str,
    ) -> Result<BTreeMap<ResourceLocation, Vec<PackResource>>> {
        validate_resource_path_prefix(path_prefix)?;
        let mut resources: BTreeMap<ResourceLocation, Vec<PackResource>> = BTreeMap::new();
        let mut admission = ResourceListingAdmission::new(Arc::clone(&self.data_budget));
        for pack in self.pack_entries() {
            if !pack.allows_domain(domain) {
                continue;
            }
            if let Some(filter) = &pack.filter {
                resources.retain(|location, stack| {
                    if filter.is_path_blocked(location.namespace(), location.path()) {
                        return false;
                    }
                    if metadata_location(location)
                        .ok()
                        .as_ref()
                        .is_some_and(|metadata_location| {
                            filter.is_path_blocked(
                                metadata_location.namespace(),
                                metadata_location.path(),
                            )
                        })
                    {
                        for resource in stack {
                            resource.metadata_path = None;
                            resource.metadata_integrity = None;
                            resource.metadata_archive_source = None;
                        }
                    }
                    true
                });
            }
            for (location, mut resource) in
                pack.list_resources(domain, path_prefix, extension, &mut admission)?
            {
                if let Some(metadata) = metadata_location(&location)
                    .ok()
                    .and_then(|metadata_location| pack.resource_file(domain, &metadata_location))
                {
                    resource.metadata_path = Some(metadata.path);
                    resource.metadata_integrity = metadata.integrity;
                    resource.metadata_archive_source = metadata.archive_source;
                }
                resources.entry(location).or_default().push(resource);
            }
        }
        Ok(resources)
    }

    fn pack_entries(&self) -> &[PackEntry] {
        &self.entries[self.start..]
    }
}

impl Default for PackResourceStack {
    fn default() -> Self {
        Self::from_roots(std::iter::empty::<PathBuf>())
    }
}

struct ResourceCollectionContext<'a> {
    pack_id: &'a str,
    namespace_dir: &'a Path,
    namespace: &'a str,
    extension: &'a str,
}

fn collect_resources(
    ctx: &ResourceCollectionContext<'_>,
    dir: &Path,
    resources: &mut BTreeMap<ResourceLocation, PackResource>,
    admission: &mut ResourceListingAdmission,
    depth: u32,
) -> Result<()> {
    admission.validate_depth(depth, &format!("{}:{}", ctx.namespace, ctx.extension))?;
    for entry in std::fs::read_dir(dir)
        .with_context(|| format!("read resource directory {}", dir.display()))?
    {
        let entry = entry.with_context(|| format!("read resource entry in {}", dir.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .with_context(|| format!("read file type {}", path.display()))?;
        if file_type.is_dir() {
            collect_resources(ctx, &path, resources, admission, depth + 1)?;
            continue;
        }
        let resource_path = relative_resource_path(ctx.namespace_dir, &path)?;
        if !resource_path.ends_with(ctx.extension) {
            continue;
        }
        let Ok(location) = ResourceLocation::new(ctx.namespace, resource_path) else {
            continue;
        };
        admission.admit(
            &location.id(),
            &format!("{}:{}", ctx.namespace, ctx.extension),
        )?;
        resources.insert(
            location.clone(),
            PackResource {
                pack_id: ctx.pack_id.to_string(),
                location,
                path: path.clone(),
                metadata_path: None,
                integrity: None,
                metadata_integrity: None,
                archive_source: None,
                metadata_archive_source: None,
            },
        );
    }
    Ok(())
}

fn relative_resource_path(root: &Path, path: &Path) -> Result<String> {
    let relative = path
        .strip_prefix(root)
        .with_context(|| format!("strip resource root {}", root.display()))?;
    let mut parts = Vec::new();
    for component in relative.components() {
        let std::path::Component::Normal(part) = component else {
            bail!("invalid resource path component in {}", path.display());
        };
        let part = part
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("non-utf8 resource path {}", path.display()))?;
        parts.push(part);
    }
    Ok(parts.join("/"))
}

fn resource_path_in(root: &Path, domain: &str, location: &ResourceLocation) -> PathBuf {
    root.join(domain)
        .join(location.namespace())
        .join(location.path())
}

#[derive(Debug)]
struct PackEntry {
    pack_id: String,
    root: PathBuf,
    asset_content_roots: Vec<PathBuf>,
    data_content_roots: Vec<PathBuf>,
    filter: Option<ResourceFilter>,
    indexed_assets: Option<Arc<VanillaAssetIndex>>,
    vanilla_namespaces: bool,
    allow_data: bool,
    archive_content: Option<ArchivePackContent>,
}

#[derive(Debug)]
struct ArchivePackContent {
    resources: ZipPackResources,
    asset_prefixes: Vec<String>,
    data_prefixes: Vec<String>,
}

impl ArchivePackContent {
    fn content_prefixes(&self, domain: &str) -> &[String] {
        match domain {
            "data" => &self.data_prefixes,
            _ => &self.asset_prefixes,
        }
    }
}

struct ResourceFile {
    path: PathBuf,
    integrity: Option<ResourceIntegrity>,
    archive_source: Option<ZipEntrySource>,
}

impl PackEntry {
    fn new_unmanaged(
        pack_id: String,
        root: PathBuf,
        data_budget: Arc<ResourceDataGenerationBudget>,
    ) -> Self {
        let metadata = read_pack_resource_metadata(&root, &data_budget)
            .ok()
            .flatten();
        Self::from_metadata(pack_id, root, metadata, false, None, false, true, None)
            .expect("lenient unmanaged pack metadata cannot fail")
    }

    fn prepare(
        pack: &SelectedClientPack,
        data_budget: Arc<ResourceDataGenerationBudget>,
    ) -> Result<Self> {
        let metadata_required = matches!(
            pack.source,
            ClientPackSource::BuiltIn { .. }
                | ClientPackSource::Startup { .. }
                | ClientPackSource::OptionsRepository { .. }
                | ClientPackSource::Server { .. }
        );
        let metadata = if matches!(pack.source, ClientPackSource::Unmanaged) {
            read_pack_resource_metadata(&pack.root, &data_budget)
                .ok()
                .flatten()
        } else {
            pack.metadata
                .as_ref()
                .map(|metadata| {
                    serde_json::from_value::<RawPackMetadata>(metadata.document().clone())
                        .context("decode client pack resource metadata sections")
                })
                .transpose()?
        };
        if metadata_required && metadata.is_none() {
            bail!("missing pack.mcmeta in {}", pack.root.display());
        }
        if let Some(index) = &pack.indexed_vanilla_assets {
            data_budget.reserve_indexed_assets_once(index.observation().retained_logical_bytes)?;
        }
        let archive = pack
            .archive
            .as_ref()
            .map(|archive| archive.resources.clone());
        let allow_data = !matches!(
            pack.source,
            ClientPackSource::Server { .. } | ClientPackSource::OptionsRepository { .. }
        );
        Self::from_metadata(
            pack.id.clone(),
            pack.root.clone(),
            metadata,
            !matches!(pack.source, ClientPackSource::Unmanaged),
            pack.indexed_vanilla_assets.as_ref().map(Arc::clone),
            matches!(pack.source, ClientPackSource::Vanilla),
            allow_data,
            archive,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_metadata(
        pack_id: String,
        root: PathBuf,
        metadata: Option<RawPackMetadata>,
        strict: bool,
        indexed_assets: Option<Arc<VanillaAssetIndex>>,
        vanilla_namespaces: bool,
        allow_data: bool,
        archive: Option<ZipPackResources>,
    ) -> Result<Self> {
        let filter = match metadata
            .as_ref()
            .and_then(|metadata| metadata.filter.as_ref())
        {
            Some(filter) => filter.prepare(strict)?,
            None => None,
        };
        let (asset_content_roots, data_content_roots, archive_content) = match archive {
            Some(resources) => {
                let asset_prefixes =
                    content_prefixes(metadata.as_ref(), CLIENT_RESOURCE_PACK_FORMAT, strict)?;
                let data_prefixes =
                    content_prefixes(metadata.as_ref(), SERVER_DATA_PACK_FORMAT, strict)?;
                (
                    Vec::new(),
                    Vec::new(),
                    Some(ArchivePackContent {
                        resources,
                        asset_prefixes,
                        data_prefixes,
                    }),
                )
            }
            None => (
                content_roots(
                    &root,
                    metadata.as_ref(),
                    CLIENT_RESOURCE_PACK_FORMAT,
                    strict,
                )?,
                content_roots(&root, metadata.as_ref(), SERVER_DATA_PACK_FORMAT, strict)?,
                None,
            ),
        };
        Ok(Self {
            pack_id,
            root,
            asset_content_roots,
            data_content_roots,
            filter,
            indexed_assets,
            vanilla_namespaces,
            allow_data,
            archive_content,
        })
    }

    fn allows_domain(&self, domain: &str) -> bool {
        domain != "data" || self.allow_data
    }

    fn content_roots(&self, domain: &str) -> &[PathBuf] {
        match domain {
            "data" => &self.data_content_roots,
            _ => &self.asset_content_roots,
        }
    }

    fn is_filtered(&self, location: &ResourceLocation) -> bool {
        self.filter
            .as_ref()
            .is_some_and(|filter| filter.is_path_blocked(location.namespace(), location.path()))
    }

    fn get_resource(&self, domain: &str, location: &ResourceLocation) -> Option<PackResource> {
        self.resource_file(domain, location)
            .map(|file| PackResource {
                pack_id: self.pack_id.clone(),
                location: location.clone(),
                path: file.path,
                metadata_path: None,
                integrity: file.integrity,
                metadata_integrity: None,
                archive_source: file.archive_source,
                metadata_archive_source: None,
            })
    }

    fn resource_file(&self, domain: &str, location: &ResourceLocation) -> Option<ResourceFile> {
        if self.vanilla_namespaces && !matches!(location.namespace(), "minecraft" | "realms") {
            return None;
        }
        if domain == "assets" {
            if let Some(indexed) = self
                .indexed_assets
                .as_ref()
                .and_then(|index| index.resource(location))
            {
                return Some(resource_file_from_indexed(indexed));
            }
        }
        if let Some(archive) = &self.archive_content {
            for prefix in archive.content_prefixes(domain).iter().rev() {
                let name = add_archive_prefix(
                    prefix,
                    &format!("{domain}/{}/{}", location.namespace(), location.path()),
                );
                if let Some(source) = archive.resources.entry(&name) {
                    return Some(ResourceFile {
                        path: source.target().to_path_buf(),
                        integrity: None,
                        archive_source: Some(source),
                    });
                }
            }
        }
        self.content_roots(domain).iter().rev().find_map(|root| {
            let path = resource_path_in(root, domain, location);
            path.is_file().then_some(ResourceFile {
                path,
                integrity: None,
                archive_source: None,
            })
        })
    }

    fn root_resource(&self, path: &str) -> Option<PackRootResource> {
        if let Some(indexed) = self
            .indexed_assets
            .as_ref()
            .and_then(|index| index.root_resource(path))
        {
            return Some(PackRootResource {
                pack_id: self.pack_id.clone(),
                path: indexed.path,
                integrity: Some(indexed.integrity),
                archive_source: None,
            });
        }
        if let Some(archive) = &self.archive_content {
            let source = archive.resources.entry(path)?;
            return Some(PackRootResource {
                pack_id: self.pack_id.clone(),
                path: source.target().to_path_buf(),
                integrity: None,
                archive_source: Some(source),
            });
        }
        let path = self.root.join(path);
        path.is_file().then_some(PackRootResource {
            pack_id: self.pack_id.clone(),
            path,
            integrity: None,
            archive_source: None,
        })
    }

    fn list_resources(
        &self,
        domain: &str,
        path_prefix: &str,
        extension: &str,
        admission: &mut ResourceListingAdmission,
    ) -> Result<BTreeMap<ResourceLocation, PackResource>> {
        let mut resources = BTreeMap::new();
        if let Some(archive) = &self.archive_content {
            for content_prefix in archive.content_prefixes(domain) {
                let root = add_archive_prefix(content_prefix, &format!("{domain}/"));
                for namespace in archive.resources.namespaces_under(&root) {
                    if validate_resource_namespace(&namespace).is_err() {
                        continue;
                    }
                    if self.vanilla_namespaces
                        && !matches!(namespace.as_str(), "minecraft" | "realms")
                    {
                        continue;
                    }
                    let namespace_root = format!("{root}{namespace}/");
                    let prefix = if path_prefix.is_empty() {
                        namespace_root.clone()
                    } else {
                        format!("{namespace_root}{path_prefix}/")
                    };
                    for (name, source, duplicate_count) in archive.resources.range_files(&prefix) {
                        let resource_path = &name[namespace_root.len()..];
                        if !resource_path.ends_with(extension) {
                            continue;
                        }
                        let Ok(location) = ResourceLocation::new(&namespace, resource_path) else {
                            continue;
                        };
                        for _ in 0..duplicate_count {
                            admission.admit(&location.id(), &format!("{namespace}:{extension}"))?;
                        }
                        resources.insert(
                            location.clone(),
                            PackResource {
                                pack_id: self.pack_id.clone(),
                                location,
                                path: source.target().to_path_buf(),
                                metadata_path: None,
                                integrity: None,
                                metadata_integrity: None,
                                archive_source: Some(source),
                                metadata_archive_source: None,
                            },
                        );
                    }
                }
            }
        }
        for root in self.content_roots(domain) {
            let domain_root = root.join(domain);
            if !domain_root.is_dir() {
                continue;
            }
            for namespace_entry in std::fs::read_dir(&domain_root)
                .with_context(|| format!("read {domain} directory {}", domain_root.display()))?
            {
                let namespace_entry = namespace_entry
                    .with_context(|| format!("read {domain} entry in {}", domain_root.display()))?;
                let namespace_dir = namespace_entry.path();
                if !namespace_entry
                    .file_type()
                    .with_context(|| format!("read file type {}", namespace_dir.display()))?
                    .is_dir()
                {
                    continue;
                }
                let namespace = namespace_entry
                    .file_name()
                    .into_string()
                    .map_err(|name| anyhow::anyhow!("non-utf8 {domain} namespace {name:?}"))?;
                if validate_resource_namespace(&namespace).is_err() {
                    continue;
                }
                if self.vanilla_namespaces && !matches!(namespace.as_str(), "minecraft" | "realms")
                {
                    continue;
                }
                let list_root = namespace_dir.join(path_prefix);
                if !list_root.is_dir() {
                    continue;
                }
                let ctx = ResourceCollectionContext {
                    pack_id: &self.pack_id,
                    namespace_dir: &namespace_dir,
                    namespace: &namespace,
                    extension,
                };
                collect_resources(&ctx, &list_root, &mut resources, admission, 1)?;
            }
        }
        if domain == "assets" {
            if let Some(index) = &self.indexed_assets {
                for (location, indexed) in index.list_resources(path_prefix, extension) {
                    admission.admit(&location.id(), "Vanilla indexed resources")?;
                    resources.insert(
                        location.clone(),
                        PackResource {
                            pack_id: self.pack_id.clone(),
                            location,
                            path: indexed.path,
                            metadata_path: None,
                            integrity: Some(indexed.integrity),
                            metadata_integrity: None,
                            archive_source: None,
                            metadata_archive_source: None,
                        },
                    );
                }
            }
        }
        Ok(resources)
    }
}

fn resource_file_from_indexed(indexed: IndexedAsset) -> ResourceFile {
    ResourceFile {
        path: indexed.path,
        integrity: Some(indexed.integrity),
        archive_source: None,
    }
}

fn metadata_location(location: &ResourceLocation) -> Result<ResourceLocation> {
    location.with_suffix(".mcmeta")
}

fn metadata_for_resource(
    domain: &str,
    location: &ResourceLocation,
    pack_entries: &[PackEntry],
    resource_pack_index: usize,
) -> Option<ResourceFile> {
    let metadata_location = metadata_location(location).ok()?;
    for pack in pack_entries[resource_pack_index..].iter().rev() {
        if !pack.allows_domain(domain) {
            continue;
        }
        if let Some(file) = pack.resource_file(domain, &metadata_location) {
            return Some(file);
        }
        if pack.is_filtered(&metadata_location) {
            break;
        }
    }
    None
}

const CLIENT_RESOURCE_PACK_FORMAT: ServerPackFormat = ServerPackFormat {
    major: 84,
    minor: 0,
};
const SERVER_DATA_PACK_FORMAT: ServerPackFormat = ServerPackFormat {
    major: 101,
    minor: 1,
};

#[derive(Debug, Deserialize)]
struct RawPackMetadata {
    filter: Option<RawResourceFilterSection>,
    overlays: Option<RawOverlaySection>,
}

#[derive(Debug, Deserialize)]
struct RawOverlaySection {
    entries: Vec<RawOverlayEntry>,
}

#[derive(Debug, Deserialize)]
struct RawOverlayEntry {
    directory: String,
    min_format: Option<RawPackFormat>,
    max_format: Option<RawPackFormat>,
    formats: Option<RawMajorFormatRange>,
}

impl RawOverlayEntry {
    fn applies_to(&self, current: ServerPackFormat, strict: bool) -> Result<bool> {
        if !is_valid_overlay_directory(&self.directory) {
            if strict {
                bail!("invalid client pack overlay directory {:?}", self.directory);
            }
            return Ok(false);
        }
        if self.min_format.is_some() != self.max_format.is_some() {
            if strict {
                bail!("client pack overlay must declare both min_format and max_format");
            }
            return Ok(false);
        }
        if let (Some(min), Some(max)) = (self.min_format, self.max_format) {
            let min = min.bottom();
            let max = max.top();
            if min > max {
                if strict {
                    bail!("client pack overlay min_format exceeds max_format");
                }
                return Ok(false);
            }
            return Ok(current >= min && current <= max);
        }
        // Vanilla `PackFormat.java:45-46` skips unknown/broken overlay entries that omit all
        // format range fields rather than failing pack load.
        let Some(formats) = self.formats else {
            return Ok(false);
        };
        let (min, max) = formats.bounds();
        if min > max {
            if strict {
                bail!("client pack overlay format minimum exceeds maximum");
            }
            return Ok(false);
        }
        Ok(formats.contains(current.major))
    }
}

#[derive(Debug, Deserialize)]
struct RawResourceFilterSection {
    block: Vec<IdentifierPatternSource>,
}

impl RawResourceFilterSection {
    fn prepare(&self, strict: bool) -> Result<Option<ResourceFilter>> {
        if self.block.len() > MAX_PACK_FILTER_RULES {
            if strict {
                bail!(
                    "client pack resource filter has {} rules, exceeding the {MAX_PACK_FILTER_RULES} rule limit",
                    self.block.len()
                );
            }
            return Ok(None);
        }
        let blocks: Result<Vec<_>, _> = self
            .block
            .iter()
            .map(IdentifierPatternSource::compile)
            .collect();
        match blocks {
            Ok(blocks) => Ok(Some(ResourceFilter::new(blocks))),
            Err(error) if strict => bail!("compile client pack resource filter: {error}"),
            Err(_) => Ok(None),
        }
    }
}

fn read_pack_resource_metadata(
    root: &Path,
    data_budget: &ResourceDataGenerationBudget,
) -> Result<Option<RawPackMetadata>> {
    let metadata_path = root.join("pack.mcmeta");
    if !metadata_path.is_file() {
        return Ok(None);
    }
    data_budget
        .read_json(&metadata_path, "client pack metadata")
        .with_context(|| format!("parse client pack metadata {}", metadata_path.display()))
        .map(Some)
}

fn content_roots(
    root: &Path,
    metadata: Option<&RawPackMetadata>,
    current_format: ServerPackFormat,
    strict: bool,
) -> Result<Vec<PathBuf>> {
    let mut roots = vec![root.to_path_buf()];
    let overlays = metadata
        .and_then(|metadata| metadata.overlays.as_ref())
        .map(|overlays| overlays.entries.as_slice())
        .unwrap_or_default();
    for overlay in overlays {
        if overlay.applies_to(current_format, strict)? {
            roots.push(root.join(&overlay.directory));
        }
    }
    Ok(roots)
}

fn content_prefixes(
    metadata: Option<&RawPackMetadata>,
    current_format: ServerPackFormat,
    strict: bool,
) -> Result<Vec<String>> {
    let mut prefixes = vec![String::new()];
    let overlays = metadata
        .and_then(|metadata| metadata.overlays.as_ref())
        .map(|overlays| overlays.entries.as_slice())
        .unwrap_or_default();
    for overlay in overlays {
        if overlay.applies_to(current_format, strict)? {
            prefixes.push(overlay.directory.clone());
        }
    }
    Ok(prefixes)
}

fn add_archive_prefix(prefix: &str, path: &str) -> String {
    if prefix.is_empty() {
        path.to_owned()
    } else {
        format!("{prefix}/{path}")
    }
}

fn is_valid_overlay_directory(directory: &str) -> bool {
    !directory.is_empty()
        && directory != "."
        && directory != ".."
        && directory
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

pub(crate) const MAX_RESOURCE_NAMESPACE_BYTES: usize = 256;
pub(crate) const MAX_RESOURCE_PATH_BYTES: usize = 2_048;

pub(crate) fn validate_resource_namespace(namespace: &str) -> Result<()> {
    if namespace.is_empty() || namespace.len() > MAX_RESOURCE_NAMESPACE_BYTES || namespace == ".." {
        bail!("invalid resource namespace {namespace:?}");
    }
    if !namespace.bytes().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-' | b'.')
    }) {
        bail!("invalid resource namespace {namespace:?}");
    }
    Ok(())
}

pub(crate) fn validate_resource_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > MAX_RESOURCE_PATH_BYTES
        || !path.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'_' | b'-' | b'.' | b'/')
        })
        || !path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
    {
        bail!("invalid resource path {path:?}");
    }
    Ok(())
}

fn validate_resource_path_prefix(path: &str) -> Result<()> {
    if path.is_empty() {
        return Ok(());
    }
    validate_resource_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource_budget::MAX_RESOURCE_DIRECTORY_DEPTH;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn resource_location_matches_vanilla_identifier_validation() {
        assert_eq!(
            ResourceLocation::parse("block/stone").unwrap().id(),
            "minecraft:block/stone"
        );
        assert_eq!(
            ResourceLocation::parse(":item/stick").unwrap().id(),
            "minecraft:item/stick"
        );
        assert!(ResourceLocation::parse("minecraft:block/stone").is_ok());
        assert!(ResourceLocation::parse("example:path.with-dash_1").is_ok());
        assert!(ResourceLocation::parse(":").is_err());
        assert!(ResourceLocation::parse("::item/stick").is_err());
        assert!(ResourceLocation::new("", "item/stick").is_err());
        assert!(ResourceLocation::parse("minecraft:Block/Stone").is_err());
        assert!(ResourceLocation::parse("bad namespace:block").is_err());
        assert!(ResourceLocation::parse("..:block").is_err());
        assert!(ResourceLocation::parse("minecraft:../block").is_err());
        assert!(ResourceLocation::parse("minecraft:textures/../block/stone.png").is_err());
        assert!(ResourceLocation::parse("minecraft:textures//block/stone.png").is_err());
    }

    #[test]
    fn recursive_resource_listing_rejects_more_than_sixty_four_levels() {
        let root = unique_temp_dir("resource-list-depth");
        let mut dir = root.join("assets/minecraft/test");
        for _ in 0..MAX_RESOURCE_DIRECTORY_DEPTH {
            dir.push("a");
        }
        write_file(&dir.join("value.json"), b"{}");
        let data_budget =
            ResourceDataGenerationBudget::new(MAX_RESOURCE_DATA_GENERATION_LOGICAL_BYTES);
        let stack = PackResourceStack::from_roots_with_budgets(
            [root.clone()],
            ResourceImageGenerationBudget::new(MAX_RESOURCE_IMAGE_GENERATION_RGBA_BYTES),
            Arc::clone(&data_budget),
        );

        let error = stack
            .list_resources("test", ".json")
            .unwrap_err()
            .to_string();
        assert!(error.contains("64 directory level limit"), "{error}");
        assert!(stack.ensure_resource_data_admitted().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resource_stack_resolves_highest_precedence_resource_and_lists_unique_ids() {
        let root = unique_temp_dir("resource-stack");
        let base = root.join("base");
        let overlay = root.join("overlay");
        write_file(
            &base
                .join("assets")
                .join("minecraft")
                .join("textures")
                .join("block")
                .join("stone.png"),
            b"base-stone",
        );
        write_file(
            &overlay
                .join("assets")
                .join("minecraft")
                .join("textures")
                .join("block")
                .join("stone.png"),
            b"overlay-stone",
        );
        write_file(
            &overlay
                .join("assets")
                .join("example")
                .join("textures")
                .join("block")
                .join("gem.png"),
            b"overlay-gem",
        );

        let stack = PackResourceStack::from_roots(vec![base, overlay]);
        assert_eq!(stack.namespaces().unwrap(), vec!["example", "minecraft"]);

        let stone = ResourceLocation::parse("minecraft:textures/block/stone.png").unwrap();
        let resolved = stack.get_resource(&stone).unwrap();
        assert!(resolved
            .path
            .ends_with("overlay/assets/minecraft/textures/block/stone.png"));
        assert_eq!(stack.get_resource_stack(&stone).len(), 2);

        let listed = stack
            .list_resources("textures/block", ".png")
            .unwrap()
            .into_iter()
            .map(|resource| resource.location.id())
            .collect::<Vec<_>>();
        assert_eq!(
            listed,
            vec![
                "example:textures/block/gem.png",
                "minecraft:textures/block/stone.png"
            ]
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resource_stack_skips_invalid_namespace_directories_when_listing() {
        let root = unique_temp_dir("resource-invalid-namespace");
        let pack = root.join("pack");
        write_file(
            &pack
                .join("assets")
                .join("BadNamespace")
                .join("textures")
                .join("block")
                .join("bad.png"),
            b"bad",
        );
        write_file(
            &pack
                .join("assets")
                .join("minecraft")
                .join("textures")
                .join("block")
                .join("stone.png"),
            b"stone",
        );

        let stack = PackResourceStack::from_roots([pack]);
        let listed = stack
            .list_resources("textures/block", ".png")
            .unwrap()
            .into_iter()
            .map(|resource| resource.location.id())
            .collect::<Vec<_>>();

        assert_eq!(stack.namespaces().unwrap(), vec!["minecraft"]);
        assert_eq!(listed, vec!["minecraft:textures/block/stone.png"]);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resource_stack_skips_invalid_resource_paths_when_listing() {
        let root = unique_temp_dir("resource-invalid-path");
        let pack = root.join("pack");
        write_file(
            &pack
                .join("assets")
                .join("minecraft")
                .join("textures")
                .join("block")
                .join("bad name.png"),
            b"bad",
        );
        write_file(
            &pack
                .join("assets")
                .join("minecraft")
                .join("textures")
                .join("block")
                .join("stone.png"),
            b"stone",
        );

        let stack = PackResourceStack::from_roots([pack]);
        let listed = stack
            .list_resources("textures/block", ".png")
            .unwrap()
            .into_iter()
            .map(|resource| resource.location.id())
            .collect::<Vec<_>>();

        assert_eq!(listed, vec!["minecraft:textures/block/stone.png"]);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resource_stack_filter_blocks_lower_priority_assets() {
        let root = unique_temp_dir("resource-filter-assets");
        let base = root.join("base");
        let filter = root.join("filter");
        write_file(
            &base
                .join("assets")
                .join("minecraft")
                .join("textures")
                .join("block")
                .join("stone.png"),
            b"base-stone",
        );
        write_file(
            &filter.join("pack.mcmeta"),
            br#"{
              "filter": {
                "block": [
                  { "namespace": "(?<=mine)craft", "path": "^models/" },
                  { "namespace": "^example$", "path": "\\Qstone.png\\E$" }
                ]
              }
            }"#,
        );

        let stack = PackResourceStack::from_roots(vec![base, filter]);
        let stone = ResourceLocation::parse("minecraft:textures/block/stone.png").unwrap();

        assert!(stack.get_resource(&stone).is_none());
        assert!(stack.get_resource_stack(&stone).is_empty());
        assert!(stack
            .list_resources("textures/block", ".png")
            .unwrap()
            .is_empty());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resource_stack_filter_keeps_current_pack_resource() {
        let root = unique_temp_dir("resource-filter-current-pack");
        let base = root.join("base");
        let overlay = root.join("overlay");
        let overlay_stone = overlay
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("block")
            .join("stone.png");
        write_file(
            &base
                .join("assets")
                .join("minecraft")
                .join("textures")
                .join("block")
                .join("stone.png"),
            b"base-stone",
        );
        write_file(&overlay_stone, b"overlay-stone");
        write_file(
            &overlay.join("pack.mcmeta"),
            br#"{
              "filter": {
                "block": [
                  {
                    "namespace": "minecraft",
                    "path": "textures/block/stone\\.png"
                  }
                ]
              }
            }"#,
        );

        let stack = PackResourceStack::from_roots(vec![base, overlay]);
        let stone = ResourceLocation::parse("minecraft:textures/block/stone.png").unwrap();
        let resolved = stack.get_resource(&stone).unwrap();
        let resource_stack = stack.get_resource_stack(&stone);

        assert!(resolved.path.ends_with(&overlay_stone));
        assert_eq!(resource_stack.len(), 1);
        assert!(resource_stack[0].path.ends_with(&overlay_stone));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn single_resource_and_list_resources_use_highest_precedence_metadata() {
        let root = unique_temp_dir("resource-metadata-precedence");
        let base = root.join("base");
        let overlay = root.join("overlay");
        let base_stone = base
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("block")
            .join("stone.png");
        let base_metadata = base_stone.with_file_name("stone.png.mcmeta");
        let overlay_metadata = overlay
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("block")
            .join("stone.png.mcmeta");
        write_file(&base_stone, b"base-stone");
        write_file(&base_metadata, b"base-metadata");
        write_file(&overlay_metadata, b"overlay-metadata");

        let stack = PackResourceStack::from_roots([base, overlay]);
        let stone = ResourceLocation::parse("minecraft:textures/block/stone.png").unwrap();
        let resolved = stack.get_resource(&stone).unwrap();
        let listed = stack.list_resources("textures/block", ".png").unwrap();
        let resource_stack = stack.get_resource_stack(&stone);

        assert!(resolved.path.ends_with(&base_stone));
        assert!(resolved
            .metadata_path
            .as_ref()
            .unwrap()
            .ends_with(&overlay_metadata));
        assert_eq!(listed.len(), 1);
        assert!(listed[0]
            .metadata_path
            .as_ref()
            .unwrap()
            .ends_with(&overlay_metadata));
        assert_eq!(resource_stack.len(), 1);
        assert!(resource_stack[0]
            .metadata_path
            .as_ref()
            .unwrap()
            .ends_with(&base_metadata));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn metadata_filter_clears_metadata_without_filtering_resource() {
        let root = unique_temp_dir("resource-metadata-filter");
        let base = root.join("base");
        let filter = root.join("filter");
        let base_stone = base
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("block")
            .join("stone.png");
        write_file(&base_stone, b"base-stone");
        write_file(
            &base_stone.with_file_name("stone.png.mcmeta"),
            b"base-metadata",
        );
        write_file(
            &filter.join("pack.mcmeta"),
            br#"{
              "filter": {
                "block": [
                  {
                    "namespace": "minecraft",
                    "path": "textures/block/stone\\.png\\.mcmeta"
                  }
                ]
              }
            }"#,
        );

        let stack = PackResourceStack::from_roots([base, filter]);
        let stone = ResourceLocation::parse("minecraft:textures/block/stone.png").unwrap();
        let resolved = stack.get_resource(&stone).unwrap();
        let listed = stack.list_resources("textures/block", ".png").unwrap();
        let resource_stack = stack.get_resource_stack(&stone);

        assert!(resolved.path.ends_with(&base_stone));
        assert_eq!(resolved.metadata_path, None);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].metadata_path, None);
        assert_eq!(resource_stack.len(), 1);
        assert_eq!(resource_stack[0].metadata_path, None);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resource_stack_filter_blocks_lower_priority_data_resources() {
        let root = unique_temp_dir("resource-filter-data");
        let base = root.join("base");
        let filter = root.join("filter");
        write_file(
            &base
                .join("data")
                .join("minecraft")
                .join("tags")
                .join("block")
                .join("logs.json"),
            br#"{"values":["minecraft:oak_log"]}"#,
        );
        write_file(
            &filter.join("pack.mcmeta"),
            br#"{
              "filter": {
                "block": [
                  {
                    "namespace": "minecraft",
                    "path": "tags/block/logs\\.json"
                  }
                ]
              }
            }"#,
        );

        let stack = PackResourceStack::from_roots(vec![base, filter]);
        let logs = ResourceLocation::parse("minecraft:tags/block/logs.json").unwrap();

        assert!(stack.get_data_resource(&logs).is_none());
        assert!(stack.get_data_resource_stack(&logs).is_empty());
        assert!(stack
            .list_data_resource_stacks("tags/block", ".json")
            .unwrap()
            .is_empty());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resource_stack_overlay_overrides_primary_within_same_pack() {
        let root = unique_temp_dir("resource-overlay-assets");
        let pack = root.join("pack");
        let primary_stone = pack
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("block")
            .join("stone.png");
        let overlay_stone = pack
            .join("overlay_84")
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("block")
            .join("stone.png");
        write_file(&primary_stone, b"primary-stone");
        write_file(&overlay_stone, b"overlay-stone");
        write_file(
            &pack.join("pack.mcmeta"),
            br#"{
              "overlays": {
                "entries": [
                  {
                    "directory": "overlay_84",
                    "min_format": [84, 0],
                    "max_format": [84, 0]
                  }
                ]
              }
            }"#,
        );

        let stack = PackResourceStack::from_roots([pack]);
        let stone = ResourceLocation::parse("minecraft:textures/block/stone.png").unwrap();
        let resolved = stack.get_resource(&stone).unwrap();
        let resource_stack = stack.get_resource_stack(&stone);
        let listed = stack.list_resources("textures/block", ".png").unwrap();

        assert!(resolved.path.ends_with(&overlay_stone));
        assert_eq!(resource_stack.len(), 1);
        assert!(resource_stack[0].path.ends_with(&overlay_stone));
        assert_eq!(listed.len(), 1);
        assert!(listed[0].path.ends_with(&overlay_stone));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resource_stack_overlays_are_selected_by_pack_type_format() {
        let root = unique_temp_dir("resource-overlay-formats");
        let pack = root.join("pack");
        let primary_texture = pack
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("block")
            .join("stone.png");
        let data_overlay_texture = pack
            .join("data_overlay")
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("block")
            .join("stone.png");
        let primary_tag = pack
            .join("data")
            .join("minecraft")
            .join("tags")
            .join("block")
            .join("logs.json");
        let data_overlay_tag = pack
            .join("data_overlay")
            .join("data")
            .join("minecraft")
            .join("tags")
            .join("block")
            .join("logs.json");
        write_file(&primary_texture, b"primary-texture");
        write_file(&data_overlay_texture, b"data-overlay-texture");
        write_file(&primary_tag, br#"{"values":["minecraft:oak_log"]}"#);
        write_file(&data_overlay_tag, br#"{"values":["minecraft:birch_log"]}"#);
        write_file(
            &pack.join("pack.mcmeta"),
            br#"{
              "overlays": {
                "entries": [
                  {
                    "directory": "data_overlay",
                    "min_format": [101, 1],
                    "max_format": [101, 1]
                  }
                ]
              }
            }"#,
        );

        let stack = PackResourceStack::from_roots([pack]);
        let stone = ResourceLocation::parse("minecraft:textures/block/stone.png").unwrap();
        let logs = ResourceLocation::parse("minecraft:tags/block/logs.json").unwrap();
        let texture = stack.get_resource(&stone).unwrap();
        let tag = stack.get_data_resource(&logs).unwrap();

        assert!(texture.path.ends_with(&primary_texture));
        assert!(tag.path.ends_with(&data_overlay_tag));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resource_stack_ignores_path_traversal_overlay_directories() {
        let root = unique_temp_dir("resource-overlay-traversal");
        let pack = root.join("pack");
        let primary_stone = pack
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("block")
            .join("stone.png");
        let escaped_stone = root
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("block")
            .join("stone.png");
        write_file(&primary_stone, b"primary-stone");
        write_file(&escaped_stone, b"escaped-stone");
        write_file(
            &pack.join("pack.mcmeta"),
            br#"{
              "overlays": {
                "entries": [
                  {
                    "directory": "..",
                    "min_format": [84, 0],
                    "max_format": [84, 0]
                  }
                ]
              }
            }"#,
        );

        let stack = PackResourceStack::from_roots([pack]);
        let stone = ResourceLocation::parse("minecraft:textures/block/stone.png").unwrap();
        let resolved = stack.get_resource(&stone).unwrap();
        let listed = stack.list_resources("textures/block", ".png").unwrap();

        assert!(resolved.path.ends_with(&primary_stone));
        assert_eq!(listed.len(), 1);
        assert!(listed[0].path.ends_with(&primary_stone));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selected_pack_overlays_accept_single_major_array_and_tolerate_missing_format_entries() {
        let root = unique_temp_dir("resource-overlay-single-major-and-missing");
        let pack = root.join("pack");
        let primary = pack.join("assets/minecraft/textures/block/stone.png");
        let overlay = pack.join("overlay_84/assets/minecraft/textures/block/stone.png");
        let skipped = pack.join("future_overlay/assets/minecraft/textures/block/stone.png");
        write_file(&primary, b"primary");
        write_file(&overlay, b"overlay-84");
        write_file(&skipped, b"future");
        write_file(
            &pack.join("pack.mcmeta"),
            br#"{
              "pack": {
                "description": "overlay test",
                "min_format": [84],
                "max_format": [84]
              },
              "overlays": {
                "entries": [
                  {
                    "directory": "overlay_84",
                    "min_format": [84],
                    "max_format": [84]
                  },
                  {
                    "directory": "future_overlay"
                  }
                ]
              }
            }"#,
        );

        let selected = SelectedClientPack::startup(0, &pack).unwrap();
        let stack = PackResourceStack::prepare_selected_client_packs(&[selected]).unwrap();
        let stone = ResourceLocation::parse("minecraft:textures/block/stone.png").unwrap();
        let resolved = stack.get_resource(&stone).unwrap();
        assert!(resolved.path.ends_with(&overlay));

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selected_pack_filter_rejects_excessive_rule_count() {
        let root = unique_temp_dir("resource-filter-rule-cap");
        let pack = root.join("pack");
        let rules: Vec<serde_json::Value> = (0..=MAX_PACK_FILTER_RULES)
            .map(|i| serde_json::json!({ "namespace": "minecraft", "path": format!("block/{i}") }))
            .collect();
        let mcmeta = serde_json::json!({
            "pack": {
                "description": "filter cap test",
                "min_format": [84, 0],
                "max_format": [84, 0]
            },
            "filter": {
                "block": rules
            }
        });
        write_file(
            &pack.join("pack.mcmeta"),
            serde_json::to_string(&mcmeta).unwrap().as_bytes(),
        );

        let selected = SelectedClientPack::startup(0, &pack).unwrap();
        let err = PackResourceStack::prepare_selected_client_packs(&[selected]).unwrap_err();
        assert!(
            format!("{err:#}").contains("rule limit"),
            "unexpected error: {err:#}"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn server_pack_cannot_supply_or_filter_data_domain_resources() {
        let root = unique_temp_dir("server-pack-data-isolation");
        let sources = root.join("sources/26.1");
        let server_pack_dir = root.join("server_pack");
        write_file(
            &sources.join("data/minecraft/tags/block/logs.json"),
            br#"{"values":["minecraft:oak_log"]}"#,
        );
        write_file(
            &server_pack_dir.join("pack.mcmeta"),
            br#"{
              "pack": {
                "description": "server pack",
                "min_format": [84, 0],
                "max_format": [84, 0]
              },
              "filter": {
                "block": [
                  { "namespace": "minecraft", "path": "tags/block/logs\\.json" }
                ]
              }
            }"#,
        );
        write_file(
            &server_pack_dir.join("data/minecraft/tags/block/logs.json"),
            br#"{"replace":true,"values":["minecraft:evil_block"]}"#,
        );
        write_file(
            &server_pack_dir.join("data/evil/tags/block/injected.json"),
            br#"{"values":["minecraft:stone"]}"#,
        );

        let roots = crate::PackRoots::from_root(&root).unwrap();
        let metadata = crate::read_client_resource_pack_metadata(&server_pack_dir).unwrap();
        let server_pack =
            SelectedClientPack::server("evil", 1, 0, &server_pack_dir, metadata).unwrap();
        let selected = crate::SelectedClientPackStack::from_startup_dirs(&roots, [])
            .unwrap()
            .with_server_packs([server_pack])
            .unwrap();
        let roots = roots.with_selected_client_packs(selected).unwrap();
        let stack = roots.resource_stack();

        let logs = ResourceLocation::parse("minecraft:tags/block/logs.json").unwrap();
        let resolved = stack.get_data_resource(&logs).unwrap();
        assert_eq!(resolved.pack_id, "vanilla");
        assert_eq!(stack.get_data_resource_stack(&logs).len(), 1);
        let listed = stack
            .list_data_resource_stacks("tags/block", ".json")
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed.contains_key(&logs));
        assert_eq!(listed[&logs].len(), 1);
        assert_eq!(listed[&logs][0].pack_id, "vanilla");

        std::fs::remove_dir_all(root).unwrap();
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        dir.push(format!("bbb-client-assets-{label}-{nanos}"));
        dir
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
}

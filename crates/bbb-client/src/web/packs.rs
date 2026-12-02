//! User-provided local `.zip` resource pack mounting (drag-and-drop, file picker, `?pack=` URL).

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

#[cfg(target_arch = "wasm32")]
use anyhow::Context;
use anyhow::{bail, Result};
use bbb_client_assets::{
    virtual_store, ClientPackCompatibility, PackRoots, SelectedClientPack, SelectedClientPackStack,
};

#[cfg(target_arch = "wasm32")]
use crate::simulation::commands::LoopWake;
#[cfg(target_arch = "wasm32")]
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
#[cfg(target_arch = "wasm32")]
use tokio::sync::oneshot;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::{closure::Closure, prelude::*, JsCast};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::JsFuture;

const WEB_USER_PACKS_ROOT: &str = "/__bbb_mem__/user-packs";
const MAX_WEB_USER_PACK_BYTES: usize = 256 * 1024 * 1024;
static NEXT_WEB_USER_PACK_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct WebUserPackRegistry {
    vanilla_roots: PackRoots,
    clear_roots: PackRoots,
    base_roots: PackRoots,
    mounted: Vec<MountedWebPack>,
    mounted_bytes: usize,
}

pub(crate) struct WebStartupPackCandidate {
    pub(crate) source_url: String,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WebStartupPackReconciliation {
    #[cfg(test)]
    pub(crate) resource_packs: Vec<String>,
    #[cfg(test)]
    pub(crate) incompatible_resource_packs: Vec<String>,
    pub(crate) removed_missing: Vec<String>,
    pub(crate) removed_incompatible: Vec<String>,
    pub(crate) became_compatible: Vec<String>,
}

pub(super) struct WebUserPackChange {
    pub(super) roots: PackRoots,
    mounted: Option<MountedWebPack>,
}

struct MountedWebPack {
    path: PathBuf,
    len: usize,
}

impl Drop for MountedWebPack {
    fn drop(&mut self) {
        virtual_store::remove_virtual_prefix(&self.path);
    }
}

struct StagedStartupCandidate {
    source_url: String,
    file_name: String,
    mounted: MountedWebPack,
    compatibility: ClientPackCompatibility,
}

impl StagedStartupCandidate {
    fn matches_stored_id(&self, stored_id: &str) -> bool {
        stored_id == self.source_url
            || stored_id == self.file_name
            || stored_id.strip_prefix("file/") == Some(self.file_name.as_str())
            || stored_id.strip_prefix("file/") == Some(self.source_url.as_str())
    }
}

fn startup_pack_file_name(source_url: &str) -> String {
    let without_query = source_url
        .split(['?', '#'])
        .next()
        .unwrap_or(source_url)
        .trim();
    let segment = without_query
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(without_query)
        .trim();
    if segment.is_empty() {
        format!("{}.zip", sanitize_pack_stem(source_url))
    } else {
        segment.to_owned()
    }
}

impl WebUserPackRegistry {
    pub(crate) fn new(vanilla_roots: PackRoots) -> Self {
        Self {
            clear_roots: vanilla_roots.clone(),
            base_roots: vanilla_roots.clone(),
            vanilla_roots,
            mounted: Vec::new(),
            mounted_bytes: 0,
        }
    }

    pub(super) fn base_roots(&self) -> &PackRoots {
        &self.base_roots
    }

    pub(super) fn remaining_bytes(&self) -> usize {
        MAX_WEB_USER_PACK_BYTES - self.mounted_bytes
    }

    /// Reconciles startup browser packs against stored `resourcePacks` and
    /// `incompatibleResourcePacks` (`Options.java:1825-1851`) for the current
    /// browser session without mutating persisted `options.txt` storage.
    ///
    /// When `stored_resource_packs` is empty, every valid fetched candidate is
    /// mounted in URL order. Otherwise, built-in packs (`programmer_art`,
    /// `high_contrast`) and fetched candidates are selected, ordered, and
    /// compatibility-checked strictly according to the stored lists.
    pub(crate) fn apply_startup_packs(
        &mut self,
        candidates: Vec<WebStartupPackCandidate>,
        stored_resource_packs: &[String],
        stored_incompatible_resource_packs: &[String],
    ) -> Result<Option<WebStartupPackReconciliation>> {
        if stored_resource_packs.is_empty() {
            for candidate in candidates {
                match self.prepare_mount(&candidate.source_url, candidate.bytes) {
                    Ok(Some(change)) => self.publish(change),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(
                            pack = %candidate.source_url,
                            %error,
                            "rejected startup Web resource pack"
                        );
                    }
                }
            }
            return Ok(None);
        }

        let mut staged_candidates: Vec<StagedStartupCandidate> = Vec::new();
        let mut staged_bytes = self.mounted_bytes;
        for candidate in candidates {
            if candidate.bytes.is_empty() {
                tracing::warn!(pack = %candidate.source_url, "ignoring empty startup Web resource pack");
                continue;
            }
            let remaining = MAX_WEB_USER_PACK_BYTES.saturating_sub(staged_bytes);
            if let Err(error) = check_pack_size(candidate.bytes.len() as u64, remaining) {
                tracing::warn!(pack = %candidate.source_url, %error, "ignoring oversized startup Web resource pack");
                continue;
            }
            if staged_candidates.iter().any(|existing| {
                existing.mounted.len == candidate.bytes.len()
                    && virtual_store::get_virtual_file(&existing.mounted.path)
                        .is_some_and(|raw| raw.as_ref() == candidate.bytes.as_slice())
            }) {
                continue;
            }
            let seq = NEXT_WEB_USER_PACK_ID.fetch_add(1, Ordering::Relaxed);
            let stem = sanitize_pack_stem(&candidate.source_url);
            let mounted = MountedWebPack {
                path: PathBuf::from(format!("{WEB_USER_PACKS_ROOT}/{seq}-{stem}.zip")),
                len: candidate.bytes.len(),
            };
            virtual_store::insert_virtual_file(&mounted.path, Arc::from(candidate.bytes));
            match SelectedClientPack::startup(staged_candidates.len(), mounted.path.clone()) {
                Ok(pack) => {
                    staged_bytes = staged_bytes.saturating_add(mounted.len);
                    staged_candidates.push(StagedStartupCandidate {
                        file_name: startup_pack_file_name(&candidate.source_url),
                        source_url: candidate.source_url,
                        mounted,
                        compatibility: pack.compatibility,
                    });
                }
                Err(error) => {
                    tracing::warn!(
                        pack = %candidate.source_url,
                        %error,
                        "ignoring invalid startup Web resource pack"
                    );
                }
            }
        }

        let builtin_requests: Vec<String> = stored_resource_packs
            .iter()
            .filter(|id| matches!(id.as_str(), "programmer_art" | "high_contrast"))
            .cloned()
            .collect();
        let mut available_builtins: BTreeMap<String, (PathBuf, ClientPackCompatibility)> =
            BTreeMap::new();
        if !builtin_requests.is_empty() {
            let discovered = SelectedClientPackStack::from_options_repository(
                &self.vanilla_roots,
                Path::new("/__bbb_mem__/resourcepacks"),
                &builtin_requests,
                &builtin_requests,
            )?;
            for pack in discovered.selected_packs.packs() {
                if pack.id != "vanilla" {
                    available_builtins
                        .insert(pack.id.clone(), (pack.root.clone(), pack.compatibility));
                }
            }
        }

        enum SelectedBrowserPack {
            BuiltIn { id: String, root: PathBuf },
            Candidate(usize),
        }

        let mut selected_order: Vec<SelectedBrowserPack> = Vec::new();
        let mut selected_ids: HashSet<String> = HashSet::from(["vanilla".to_owned()]);
        #[cfg(test)]
        let mut retained = Vec::new();
        let mut incompatible = stored_incompatible_resource_packs.to_vec();
        let mut removed_missing = Vec::new();
        let mut removed_incompatible = Vec::new();
        let mut became_compatible = Vec::new();

        for stored_id in stored_resource_packs {
            if stored_id == "vanilla" {
                #[cfg(test)]
                retained.push(stored_id.clone());
                continue;
            }
            let matched = if let Some((root, compatibility)) = available_builtins.get(stored_id) {
                Some((
                    stored_id.clone(),
                    *compatibility,
                    SelectedBrowserPack::BuiltIn {
                        id: stored_id.clone(),
                        root: root.clone(),
                    },
                ))
            } else {
                staged_candidates
                    .iter()
                    .enumerate()
                    .find(|(_, candidate)| candidate.matches_stored_id(stored_id))
                    .map(|(idx, candidate)| {
                        (
                            format!("file/{}", candidate.file_name),
                            candidate.compatibility,
                            SelectedBrowserPack::Candidate(idx),
                        )
                    })
            };

            let Some((canonical_id, compatibility, entry)) = matched else {
                removed_missing.push(stored_id.clone());
                continue;
            };

            let accepted_incompatible = incompatible.iter().any(|id| id == stored_id);
            if compatibility != ClientPackCompatibility::Compatible && !accepted_incompatible {
                removed_incompatible.push(stored_id.clone());
                continue;
            }
            if compatibility == ClientPackCompatibility::Compatible && accepted_incompatible {
                if let Some(pos) = incompatible.iter().position(|id| id == stored_id) {
                    incompatible.remove(pos);
                }
                became_compatible.push(stored_id.clone());
            }

            #[cfg(test)]
            retained.push(stored_id.clone());
            if selected_ids.insert(canonical_id) {
                selected_order.push(entry);
            }
        }

        let mut seen_candidate = false;
        let mut interleaved = false;
        let mut selected_builtin_ids = Vec::new();
        for entry in &selected_order {
            match entry {
                SelectedBrowserPack::BuiltIn { id, .. } => {
                    selected_builtin_ids.push(id.clone());
                    if seen_candidate {
                        interleaved = true;
                    }
                }
                SelectedBrowserPack::Candidate(_) => seen_candidate = true,
            }
        }

        let builtin_only_stack = if selected_builtin_ids.is_empty() {
            self.vanilla_roots
                .selected_client_packs()
                .ok_or_else(|| anyhow::anyhow!("web roots have no selected client pack stack"))?
                .clone()
        } else {
            SelectedClientPackStack::from_options_repository(
                &self.vanilla_roots,
                Path::new("/__bbb_mem__/resourcepacks"),
                &selected_builtin_ids,
                &selected_builtin_ids,
            )?
            .selected_packs
        };
        let clear_roots = self
            .vanilla_roots
            .clone()
            .with_selected_client_packs(builtin_only_stack.clone())?;

        let mut selected_candidate_indices = Vec::new();
        let stack = if !interleaved {
            let mut stack = builtin_only_stack;
            for entry in &selected_order {
                if let SelectedBrowserPack::Candidate(idx) = *entry {
                    selected_candidate_indices.push(idx);
                    stack = stack.with_startup_pack(staged_candidates[idx].mounted.path.clone())?;
                }
            }
            stack
        } else {
            let mut stack = self
                .vanilla_roots
                .selected_client_packs()
                .ok_or_else(|| anyhow::anyhow!("web roots have no selected client pack stack"))?
                .clone();
            for entry in &selected_order {
                match entry {
                    SelectedBrowserPack::BuiltIn { root, .. } => {
                        stack = stack.with_startup_pack(root.clone())?;
                    }
                    SelectedBrowserPack::Candidate(idx) => {
                        selected_candidate_indices.push(*idx);
                        stack = stack
                            .with_startup_pack(staged_candidates[*idx].mounted.path.clone())?;
                    }
                }
            }
            stack
        };

        let mut staged_slots: Vec<Option<StagedStartupCandidate>> =
            staged_candidates.into_iter().map(Some).collect();
        let mut mounted = Vec::with_capacity(selected_candidate_indices.len());
        let mut mounted_bytes = 0usize;
        for idx in selected_candidate_indices {
            if let Some(candidate) = staged_slots[idx].take() {
                mounted_bytes = mounted_bytes.saturating_add(candidate.mounted.len);
                mounted.push(candidate.mounted);
            }
        }
        drop(staged_slots);

        self.clear_roots = clear_roots;
        self.base_roots = self
            .vanilla_roots
            .clone()
            .with_selected_client_packs(stack)?;
        self.mounted = mounted;
        self.mounted_bytes = mounted_bytes;

        Ok(Some(WebStartupPackReconciliation {
            #[cfg(test)]
            resource_packs: retained,
            #[cfg(test)]
            incompatible_resource_packs: incompatible,
            removed_missing,
            removed_incompatible,
            became_compatible,
        }))
    }

    pub(super) fn prepare_mount(
        &self,
        display_name: &str,
        bytes: Vec<u8>,
    ) -> Result<Option<WebUserPackChange>> {
        if bytes.is_empty() {
            bail!("resource pack is empty");
        }
        check_pack_size(bytes.len() as u64, self.remaining_bytes())?;
        if self.mounted.iter().any(|pack| {
            pack.len == bytes.len()
                && virtual_store::get_virtual_file(&pack.path)
                    .is_some_and(|existing| existing.as_ref() == bytes.as_slice())
        }) {
            return Ok(None);
        }

        let seq = NEXT_WEB_USER_PACK_ID.fetch_add(1, Ordering::Relaxed);
        let stem = sanitize_pack_stem(display_name);
        let mounted = MountedWebPack {
            path: PathBuf::from(format!("{WEB_USER_PACKS_ROOT}/{seq}-{stem}.zip")),
            len: bytes.len(),
        };
        virtual_store::insert_virtual_file(&mounted.path, Arc::from(bytes));

        let stack = self
            .base_roots
            .selected_client_packs()
            .ok_or_else(|| anyhow::anyhow!("web roots have no selected client pack stack"))?
            .with_startup_pack(mounted.path.clone())?;
        let roots = self.base_roots.clone().with_selected_client_packs(stack)?;
        Ok(Some(WebUserPackChange {
            roots,
            mounted: Some(mounted),
        }))
    }

    pub(super) fn prepare_clear(&self) -> Option<WebUserPackChange> {
        (!self.mounted.is_empty()).then(|| WebUserPackChange {
            roots: self.clear_roots.clone(),
            mounted: None,
        })
    }

    pub(super) fn publish(&mut self, change: WebUserPackChange) {
        self.base_roots = change.roots;
        if let Some(pack) = change.mounted {
            self.mounted_bytes += pack.len;
            self.mounted.push(pack);
        } else {
            self.mounted.clear();
            self.mounted_bytes = 0;
        }
    }
}

fn check_pack_size(total_bytes: u64, remaining_bytes: usize) -> Result<()> {
    if total_bytes > remaining_bytes as u64 {
        bail!("exceeds the 256 MiB local ZIP budget ({remaining_bytes} bytes remaining)");
    }
    Ok(())
}

fn sanitize_pack_stem(name: &str) -> String {
    let trimmed = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    let without_ext = trimmed
        .strip_suffix(".zip")
        .or_else(|| trimmed.strip_suffix(".ZIP"))
        .unwrap_or(trimmed);
    let sanitized = without_ext
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    let cleaned = sanitized.trim_matches(['.', '_', '-']);
    if cleaned.is_empty() {
        "pack".to_string()
    } else {
        cleaned.chars().take(64).collect()
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) enum WebPackAction {
    Mount(String, Vec<u8>),
    Clear,
}

#[cfg(target_arch = "wasm32")]
pub(super) struct WebPackRequest {
    pub(super) action: WebPackAction,
    pub(super) completion: oneshot::Sender<Result<bool>>,
}

#[cfg(target_arch = "wasm32")]
pub(super) struct WebPackControls {
    input: web_sys::HtmlInputElement,
    clear: web_sys::HtmlElement,
    status: Option<web_sys::Element>,
    busy: Cell<bool>,
    remaining_bytes: Cell<usize>,
    pending: RefCell<Option<WebPackRequest>>,
}

#[cfg(target_arch = "wasm32")]
impl WebPackControls {
    pub(super) fn take_request(&self) -> Option<WebPackRequest> {
        self.pending.borrow_mut().take()
    }

    pub(super) fn set_remaining_bytes(&self, remaining_bytes: usize) {
        self.remaining_bytes.set(remaining_bytes);
        if let Err(error) = self.clear.toggle_attribute_with_force(
            "disabled",
            self.busy.get() || remaining_bytes == MAX_WEB_USER_PACK_BYTES,
        ) {
            tracing::warn!(?error, "failed to update clear local packs button");
        }
    }

    fn set_status_text(&self, text: &str) {
        if let Some(status) = &self.status {
            status.set_text_content(Some(text));
        }
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.input.set_disabled(busy);
        self.set_remaining_bytes(self.remaining_bytes.get());
    }

    async fn run(&self, action: WebPackAction, loop_wake: &LoopWake) -> Result<bool> {
        let (completion, result) = oneshot::channel();
        self.pending
            .replace(Some(WebPackRequest { action, completion }));
        loop_wake.wake();
        result.await.context("local resource pack reload ended")?
    }
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static WEB_PACK_FILE_INPUT: RefCell<Option<web_sys::HtmlInputElement>> = const { RefCell::new(None) };
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn open_web_resource_pack_picker() -> bool {
    WEB_PACK_FILE_INPUT.with(|slot| {
        let Some(input) = slot.borrow().clone() else {
            return false;
        };
        if input.disabled() {
            return false;
        }
        input.click();
        true
    })
}

#[cfg(target_arch = "wasm32")]
#[derive(Default)]
struct PackSelectionSummary {
    mounted: usize,
    duplicates: usize,
    rejected: usize,
    last_error: String,
}

#[cfg(target_arch = "wasm32")]
impl PackSelectionSummary {
    fn record(&mut self, name: &str, outcome: Result<bool>) {
        match outcome {
            Ok(true) => self.mounted += 1,
            Ok(false) => self.duplicates += 1,
            Err(error) => {
                tracing::warn!(pack = %name, %error, "rejected local Web resource pack");
                self.rejected += 1;
                self.last_error = format!(" {name}: {error:#}");
            }
        }
    }

    fn display(&self, status: &web_sys::Element) {
        status.set_text_content(Some(&format!(
            "{} added, {} already active, {} rejected.{}",
            self.mounted, self.duplicates, self.rejected, self.last_error
        )));
    }
}

#[cfg(target_arch = "wasm32")]
fn enqueue_browser_file_list(
    files: web_sys::FileList,
    controls: &Rc<WebPackControls>,
    loop_wake: &Arc<LoopWake>,
) {
    if files.length() == 0 || controls.busy.get() {
        return;
    }
    // Drop-event FileList contents are only accessible during the event.
    let selected: Vec<_> = (0..files.length())
        .filter_map(|index| files.get(index))
        .collect();
    controls.set_busy(true);
    let controls = Rc::clone(controls);
    let loop_wake = Arc::clone(loop_wake);
    wasm_bindgen_futures::spawn_local(async move {
        let mut summary = PackSelectionSummary::default();
        for file in selected {
            let name = file.name();
            controls.set_status_text(&format!("Loading {name}…"));
            let outcome = match browser_file_bytes(&file, controls.remaining_bytes.get()).await {
                Ok(bytes) => {
                    controls
                        .run(WebPackAction::Mount(name.clone(), bytes), &loop_wake)
                        .await
                }
                Err(error) => Err(error),
            };
            summary.record(&name, outcome);
        }
        if let Some(status) = &controls.status {
            summary.display(status);
        }
        controls.set_busy(false);
    });
}

#[cfg(target_arch = "wasm32")]
async fn browser_file_bytes(file: &web_sys::File, remaining_bytes: usize) -> Result<Vec<u8>> {
    if !file.name().to_ascii_lowercase().ends_with(".zip") {
        bail!("select a .zip file");
    }
    check_pack_size(file.size() as u64, remaining_bytes)?;
    read_pack_stream(file.stream(), remaining_bytes).await
}

#[cfg(target_arch = "wasm32")]
pub(super) fn install_web_pack_drop_and_picker(
    document: &web_sys::Document,
    canvas: &web_sys::HtmlCanvasElement,
    loop_wake: Arc<LoopWake>,
    remaining_bytes: usize,
) -> Option<Rc<WebPackControls>> {
    let Some(input_element) = document.get_element_by_id("bbb-pack-picker") else {
        tracing::warn!("missing #bbb-pack-picker element; web resource pack picker disabled");
        return None;
    };
    let Ok(input) = input_element.dyn_into::<web_sys::HtmlInputElement>() else {
        tracing::warn!("#bbb-pack-picker is not an HTML input; web resource pack picker disabled");
        return None;
    };
    let Some(clear_element) = document.get_element_by_id("bbb-pack-clear") else {
        tracing::warn!("missing #bbb-pack-clear element; web resource pack picker disabled");
        return None;
    };
    let Ok(clear) = clear_element.dyn_into::<web_sys::HtmlElement>() else {
        tracing::warn!("#bbb-pack-clear is not an HTML element; web resource pack picker disabled");
        return None;
    };
    let controls = Rc::new(WebPackControls {
        input: input.clone(),
        clear: clear.clone(),
        status: pack_status(document),
        busy: Cell::new(false),
        remaining_bytes: Cell::new(remaining_bytes),
        pending: RefCell::new(None),
    });
    controls.set_remaining_bytes(remaining_bytes);

    let on_dragover =
        Closure::<dyn FnMut(web_sys::DragEvent)>::new(move |ev: web_sys::DragEvent| {
            ev.prevent_default();
            if let Some(dt) = ev.data_transfer() {
                dt.set_drop_effect("copy");
            }
        });
    let _ =
        canvas.add_event_listener_with_callback("dragover", on_dragover.as_ref().unchecked_ref());
    on_dragover.forget();

    let drop_wake = Arc::clone(&loop_wake);
    let drop_controls = Rc::clone(&controls);
    let on_drop = Closure::<dyn FnMut(web_sys::DragEvent)>::new(move |ev: web_sys::DragEvent| {
        ev.prevent_default();
        if let Some(files) = ev.data_transfer().and_then(|dt| dt.files()) {
            enqueue_browser_file_list(files, &drop_controls, &drop_wake);
        }
    });
    let _ = canvas.add_event_listener_with_callback("drop", on_drop.as_ref().unchecked_ref());
    on_drop.forget();

    let picker_input = input.clone();
    let picker_controls = Rc::clone(&controls);
    let picker_wake = Arc::clone(&loop_wake);
    let on_change = Closure::<dyn FnMut()>::new(move || {
        if let Some(files) = picker_input.files() {
            enqueue_browser_file_list(files, &picker_controls, &picker_wake);
        }
        picker_input.set_value("");
    });
    if let Err(error) =
        input.add_event_listener_with_callback("change", on_change.as_ref().unchecked_ref())
    {
        tracing::warn!(?error, "failed to register resource pack picker listener");
    } else {
        on_change.forget();
    }
    WEB_PACK_FILE_INPUT.with(|slot| *slot.borrow_mut() = Some(input));

    let clear_controls = Rc::clone(&controls);
    let on_clear = Closure::<dyn FnMut()>::new(move || {
        clear_controls.set_busy(true);
        clear_controls.set_status_text("Clearing local resource packs…");
        let controls = Rc::clone(&clear_controls);
        let loop_wake = Arc::clone(&loop_wake);
        wasm_bindgen_futures::spawn_local(async move {
            let message = match controls.run(WebPackAction::Clear, &loop_wake).await {
                Ok(_) => "Local resource packs cleared.".to_string(),
                Err(error) => format!("Could not clear local resource packs: {error:#}"),
            };
            controls.set_status_text(&message);
            controls.set_busy(false);
        });
    });
    if let Err(error) =
        clear.add_event_listener_with_callback("click", on_clear.as_ref().unchecked_ref())
    {
        tracing::warn!(?error, "failed to register clear local packs button");
    } else {
        on_clear.forget();
    }

    if let Some(container) = document
        .get_element_by_id("bbb-pack-controls")
        .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
    {
        container.set_hidden(super::dom_has_pointer_lock());
        let on_pointer_lock_change = Closure::<dyn FnMut()>::new(move || {
            container.set_hidden(super::dom_has_pointer_lock());
        });
        if let Err(error) = document.add_event_listener_with_callback(
            "pointerlockchange",
            on_pointer_lock_change.as_ref().unchecked_ref(),
        ) {
            tracing::warn!(
                ?error,
                "failed to register resource pack controls pointer lock listener"
            );
        } else {
            on_pointer_lock_change.forget();
        }
    } else {
        tracing::warn!("missing #bbb-pack-controls HTML element");
    }

    Some(controls)
}

#[cfg(target_arch = "wasm32")]
fn pack_status(document: &web_sys::Document) -> Option<web_sys::Element> {
    document.get_element_by_id("bbb-pack-status")
}

#[cfg(target_arch = "wasm32")]
fn startup_pack_fetch_url(window: &web_sys::Window, raw_url: &str) -> String {
    let Ok(origin) = window.location().origin() else {
        return raw_url.to_string();
    };
    let Ok(parsed) = web_sys::Url::new_with_base(raw_url, &origin) else {
        return raw_url.to_string();
    };
    let protocol = parsed.protocol();
    if (protocol == "http:" || protocol == "https:") && parsed.origin() != origin {
        let encoded: String = js_sys::encode_uri_component(&parsed.href()).into();
        return format!("/proxy/pack?url={encoded}");
    }
    raw_url.to_string()
}

#[cfg(target_arch = "wasm32")]
pub(super) async fn mount_startup_pack_urls(
    window: &web_sys::Window,
    registry: &mut WebUserPackRegistry,
    urls: &[String],
    stored_resource_packs: &[String],
    stored_incompatible_resource_packs: &[String],
) -> Option<WebStartupPackReconciliation> {
    let mut summary = PackSelectionSummary::default();
    let mut candidates = Vec::with_capacity(urls.len());
    let mut remaining_budget = registry.remaining_bytes();
    for url in urls {
        let fetch_url = startup_pack_fetch_url(window, url);
        let outcome = async {
            let response = super::fetch_response(window, &fetch_url).await?;
            let stream = response
                .body()
                .context("resource pack response has no body")?;
            if let Some(len) = response
                .headers()
                .get("content-length")
                .ok()
                .flatten()
                .and_then(|value| value.parse().ok())
            {
                if let Err(error) = check_pack_size(len, remaining_budget) {
                    let _ = JsFuture::from(stream.cancel()).await;
                    return Err(error);
                }
            }
            let bytes = read_pack_stream(stream, remaining_budget).await?;
            remaining_budget = remaining_budget.saturating_sub(bytes.len());
            Ok(bytes)
        }
        .await;
        match outcome {
            Ok(bytes) => {
                candidates.push(WebStartupPackCandidate {
                    source_url: url.clone(),
                    bytes,
                });
                summary.record(url, Ok(true));
            }
            Err(error) => summary.record(url, Err(error)),
        }
    }
    let reconciliation = match registry.apply_startup_packs(
        candidates,
        stored_resource_packs,
        stored_incompatible_resource_packs,
    ) {
        Ok(reconciliation) => reconciliation,
        Err(error) => {
            tracing::warn!(%error, "failed to apply stored browser resource pack options");
            None
        }
    };
    if !urls.is_empty() {
        if let Some(status) = window.document().as_ref().and_then(pack_status) {
            summary.display(&status);
        }
    }
    reconciliation
}

#[cfg(target_arch = "wasm32")]
async fn read_pack_stream(
    stream: web_sys::ReadableStream,
    remaining_bytes: usize,
) -> Result<Vec<u8>> {
    let reader = stream
        .get_reader()
        .unchecked_into::<web_sys::ReadableStreamDefaultReader>();
    let mut bytes = Vec::new();
    loop {
        let next = JsFuture::from(reader.read())
            .await
            .map_err(|error| anyhow::anyhow!("read resource pack: {error:?}"))?
            .unchecked_into::<js_sys::IteratorNext>();
        if next.done() {
            return Ok(bytes);
        }
        let chunk = next.value().unchecked_into::<js_sys::Uint8Array>();
        let start = bytes.len();
        let total = start as u64 + u64::from(chunk.length());
        if let Err(error) = check_pack_size(total, remaining_bytes) {
            let _ = JsFuture::from(reader.cancel()).await;
            return Err(error);
        }
        let end = total as usize;
        if end > bytes.capacity() {
            let capacity = end.max(2 * bytes.capacity()).min(remaining_bytes);
            bytes.reserve_exact(capacity - start);
        }
        bytes.resize(end, 0);
        chunk.copy_to(&mut bytes[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            for &(name, data) in entries {
                zip.start_file(name, opts).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn language_pack(translation: &str) -> Vec<u8> {
        make_zip(&[
            (
                "pack.mcmeta",
                br#"{"pack":{"description":"pack","min_format":[84,0],"max_format":[84,0]}}"#,
            ),
            (
                "assets/minecraft/lang/en_us.json",
                format!(r#"{{"menu.singleplayer":"{translation}"}}"#).as_bytes(),
            ),
        ])
    }

    #[test]
    fn web_user_pack_registry_preserves_priority_and_releases_cleared_archives() {
        let vanilla_roots =
            PackRoots::from_web_bundle(Arc::from(language_pack("Vanilla")), None, None).unwrap();
        let mut registry = WebUserPackRegistry::new(vanilla_roots);
        let label = |roots: &PackRoots| {
            roots
                .load_language_catalog("en_us")
                .unwrap()
                .get_or_key("menu.singleplayer")
                .to_owned()
        };

        let first = language_pack("First");
        let second = language_pack("Second");
        let mount = |registry: &mut WebUserPackRegistry, bytes| {
            let change = registry
                .prepare_mount("example.zip", bytes)
                .unwrap()
                .unwrap();
            registry.publish(change);
        };
        mount(&mut registry, first.clone());
        mount(&mut registry, second.clone());

        assert!(registry
            .prepare_mount("renamed.zip", first.clone())
            .unwrap()
            .is_none());
        assert!(registry
            .prepare_mount("corrupt.zip", b"not-a-zip".to_vec())
            .is_err());
        assert_eq!(label(registry.base_roots()), "Second");
        let remaining = registry.remaining_bytes();
        assert_eq!(
            remaining,
            MAX_WEB_USER_PACK_BYTES - first.len() - second.len()
        );
        assert!(check_pack_size(remaining as u64, remaining).is_ok());
        assert!(check_pack_size(remaining as u64 + 1, remaining).is_err());

        let roots = registry.base_roots();
        let archive = roots.resource_pack_dirs()[1].clone();
        let resource =
            bbb_client_assets::ResourceLocation::parse("minecraft:lang/en_us.json").unwrap();
        let entry = roots.resource_stack().get_resource(&resource).unwrap();
        let cache = entry.materialized_path().unwrap().to_path_buf();
        let clear = registry.prepare_clear().unwrap();

        assert_eq!(label(registry.base_roots()), "Second");
        assert!(virtual_store::has_virtual_file(&archive));
        assert!(virtual_store::has_virtual_file(&cache));

        registry.publish(clear);
        assert_eq!(label(registry.base_roots()), "Vanilla");
        assert_eq!(registry.remaining_bytes(), MAX_WEB_USER_PACK_BYTES);
        assert!(!virtual_store::has_virtual_file(&archive));
        assert!(!virtual_store::has_virtual_file(&cache));

        mount(&mut registry, first);
        assert_eq!(label(registry.base_roots()), "First");
    }

    fn language_pack_with_format(translation: &str, format: u32) -> Vec<u8> {
        let mcmeta = if format > 64 {
            format!(
                r#"{{"pack":{{"description":"pack","min_format":[{format},0],"max_format":[{format},0]}}}}"#
            )
        } else {
            format!(r#"{{"pack":{{"description":"pack","pack_format":{format}}}}}"#)
        };
        make_zip(&[
            ("pack.mcmeta", mcmeta.as_bytes()),
            (
                "assets/minecraft/lang/en_us.json",
                format!(r#"{{"menu.singleplayer":"{translation}"}}"#).as_bytes(),
            ),
        ])
    }

    #[test]
    fn browser_startup_reconciles_stored_pack_selection_order_builtins_and_incompatibility() {
        let builtin_hc = language_pack("HighContrast");
        let vanilla_bundle = make_zip(&[
            (
                "pack.mcmeta",
                br#"{"pack":{"description":"vanilla","min_format":[84,0],"max_format":[84,0]}}"#,
            ),
            (
                "assets/minecraft/lang/en_us.json",
                br#"{"menu.singleplayer":"Vanilla"}"#,
            ),
            (
                "assets/minecraft/resourcepacks/high_contrast.zip",
                &builtin_hc,
            ),
        ]);
        let vanilla_roots =
            PackRoots::from_web_bundle(Arc::from(vanilla_bundle), None, None).unwrap();
        let label = |roots: &PackRoots| {
            roots
                .load_language_catalog("en_us")
                .unwrap()
                .get_or_key("menu.singleplayer")
                .to_owned()
        };

        // Case 1: Stored order reorders URL packs, enables built-in high_contrast,
        // rejects unapproved incompatible pack, and cleans became-compatible approval.
        let mut registry = WebUserPackRegistry::new(vanilla_roots.clone());
        let reconciliation = registry
            .apply_startup_packs(
                vec![
                    WebStartupPackCandidate {
                        source_url: "/packs/alpha.zip".into(),
                        bytes: language_pack("Alpha"),
                    },
                    WebStartupPackCandidate {
                        source_url: "/packs/beta.zip".into(),
                        bytes: language_pack("Beta"),
                    },
                    WebStartupPackCandidate {
                        source_url: "/packs/legacy.zip".into(),
                        bytes: language_pack_with_format("Legacy", 63),
                    },
                ],
                &[
                    "vanilla".into(),
                    "file/beta.zip".into(),
                    "high_contrast".into(),
                    "alpha.zip".into(),
                    "file/legacy.zip".into(),
                    "file/missing.zip".into(),
                ],
                &["alpha.zip".into()],
            )
            .unwrap()
            .expect("stored list reconciliation");
        assert_eq!(label(registry.base_roots()), "Alpha");
        assert_eq!(
            reconciliation.resource_packs,
            vec!["vanilla", "file/beta.zip", "high_contrast", "alpha.zip"]
        );
        assert!(reconciliation.incompatible_resource_packs.is_empty());
        assert_eq!(reconciliation.removed_missing, vec!["file/missing.zip"]);
        assert_eq!(reconciliation.removed_incompatible, vec!["file/legacy.zip"]);
        assert_eq!(reconciliation.became_compatible, vec!["alpha.zip"]);

        // Clearing user packs keeps the stored built-in pack active.
        let clear = registry.prepare_clear().unwrap();
        registry.publish(clear);
        assert_eq!(label(registry.base_roots()), "HighContrast");

        // Case 2: Approving an incompatible pack in incompatibleResourcePacks mounts it.
        let mut approved_registry = WebUserPackRegistry::new(vanilla_roots);
        let approved = approved_registry
            .apply_startup_packs(
                vec![WebStartupPackCandidate {
                    source_url: "/packs/legacy.zip".into(),
                    bytes: language_pack_with_format("Legacy", 63),
                }],
                &["vanilla".into(), "file/legacy.zip".into()],
                &["file/legacy.zip".into()],
            )
            .unwrap()
            .expect("approved incompatible reconciliation");
        assert_eq!(label(approved_registry.base_roots()), "Legacy");
        assert_eq!(approved.resource_packs, vec!["vanilla", "file/legacy.zip"]);
        assert_eq!(
            approved.incompatible_resource_packs,
            vec!["file/legacy.zip"]
        );
        assert!(approved.removed_incompatible.is_empty());
    }

    #[test]
    fn browser_startup_reconciliation_is_session_only_and_preserves_saved_pack_options() {
        let dir = std::env::temp_dir().join(format!(
            "bbb-web-pack-reconcile-session-only-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let options_path = dir.join("options.txt");
        let _ = std::fs::remove_file(&options_path);

        let mut stored = crate::options::ClientOptionsFile::load(
            options_path.clone(),
            crate::options::ClientOptionHost::default(),
        )
        .unwrap();
        stored
            .save_web_raw_overrides(&[
                ("resourcePacks", r#"["vanilla","file/example.zip"]"#),
                ("incompatibleResourcePacks", r#"["file/legacy.zip"]"#),
            ])
            .unwrap();

        // Tab opens without `?pack=` (or a pack fetch fails once): startup
        // reconciliation skips the missing pack for this session only.
        let vanilla_roots =
            PackRoots::from_web_bundle(Arc::from(language_pack("Vanilla")), None, None).unwrap();
        let mut registry = WebUserPackRegistry::new(vanilla_roots);
        let mut live_options = crate::options::ClientOptionsFile::load(
            options_path.clone(),
            crate::options::ClientOptionHost::default(),
        )
        .unwrap();
        let stored_packs: Vec<String> =
            serde_json::from_str(live_options.options().raw("resourcePacks").unwrap()).unwrap();
        let stored_incompatible: Vec<String> = serde_json::from_str(
            live_options
                .options()
                .raw("incompatibleResourcePacks")
                .unwrap(),
        )
        .unwrap();
        let reconciliation = registry
            .apply_startup_packs(Vec::new(), &stored_packs, &stored_incompatible)
            .unwrap()
            .expect("session reconciliation");
        assert_eq!(reconciliation.resource_packs, vec!["vanilla"]);
        assert_eq!(reconciliation.removed_missing, vec!["file/example.zip"]);

        // A later unrelated hotkey save must not erase the saved pack lists.
        live_options
            .apply(&[crate::options::ClientOptionWrite {
                key: "advancedItemTooltips",
                value: crate::options::ClientOptionValue::Boolean(true),
            }])
            .unwrap();

        let reloaded = crate::options::ClientOptions::load(
            &options_path,
            crate::options::ClientOptionHost::default(),
        )
        .unwrap();
        assert_eq!(
            reloaded.raw("resourcePacks"),
            Some(r#"["vanilla","file/example.zip"]"#)
        );
        assert_eq!(
            reloaded.raw("incompatibleResourcePacks"),
            Some(r#"["file/legacy.zip"]"#)
        );
        assert_eq!(reloaded.raw("advancedItemTooltips"), Some("true"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

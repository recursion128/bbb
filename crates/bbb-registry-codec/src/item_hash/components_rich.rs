//! HashOps encoding for rich `Component` trees and `ResolvableProfile`.

use bbb_facts::data_component_types::{
    vanilla_data_component_type, VANILLA_DATA_COMPONENT_PROFILE_TYPE_ID,
};
use bbb_facts::player_names::valid_player_name;
use bbb_facts::PersistentRegistryTagMembers;
use bbb_protocol::component::{
    canonical_component_codec_value_with_registry, CanonicalComponentCodecValue,
    CanonicalComponentOwnerValue,
};
use bbb_protocol::packets::{
    PlayerModelTypeSummary, ResolvableProfileKindSummary, ResolvableProfileSummary,
};
use bbb_protocol::NbtSummaryValue;

use crate::registry_codec::dialog_source::decode_dialog_source;
use crate::registry_codec::recursive_values::RegistryCodecDecodeContext;
use crate::registry_codec::{RegistryElementSource, RegistryElementValueRef};

use super::components::hash_component_value_at_depth;
use super::ops::{
    hash_boolean, hash_empty_map, hash_float, hash_int, hash_int_array, hash_java_string,
    hash_list, hash_map, hash_nbt, hash_record, hash_string, normalize_codec_identifier,
    normalize_java_identifier,
};
use super::ItemHashLookup;

const MAX_COMPONENT_HASH_DEPTH: usize = 128;

pub fn hash_component(lookup: &dyn ItemHashLookup, value: &NbtSummaryValue) -> Option<u32> {
    hash_component_at_depth(lookup, value, 0)
}

pub(super) fn hash_component_at_depth(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    let canonical =
        canonical_component_codec_value_with_registry(value, lookup.content_registry()).ok()?;
    hash_canonical_component_value(lookup, &canonical, depth)
}

fn hash_canonical_component_value(
    lookup: &dyn ItemHashLookup,
    value: &CanonicalComponentCodecValue<'_>,
    depth: usize,
) -> Option<u32> {
    match value {
        CanonicalComponentCodecValue::Boolean(value) => Some(hash_boolean(*value)),
        CanonicalComponentCodecValue::Int(value) => Some(hash_int(*value)),
        CanonicalComponentCodecValue::String(value) => Some(hash_java_string(value)),
        CanonicalComponentCodecValue::List(values) => {
            let mut hashes = Vec::with_capacity(values.len());
            for item in values {
                hashes.push(hash_canonical_component_value(lookup, item, depth)?);
            }
            Some(hash_list(hashes))
        }
        CanonicalComponentCodecValue::IntArray(values) => {
            Some(hash_int_array(values.iter().copied()))
        }
        CanonicalComponentCodecValue::Object(fields) => {
            let mut entries = Vec::with_capacity(fields.len());
            for (name, field_value) in fields {
                if *name == "components" {
                    if let CanonicalComponentCodecValue::Owner(
                        CanonicalComponentOwnerValue::ItemComponentPatch,
                        raw,
                    ) = field_value
                    {
                        if let Some(patch_hash) =
                            hash_hover_item_component_patch(lookup, raw, depth)?
                        {
                            entries.push((hash_string(name), patch_hash));
                        }
                        continue;
                    }
                }
                entries.push((
                    hash_string(name),
                    hash_canonical_component_value(lookup, field_value, depth)?,
                ));
            }
            Some(hash_map(entries))
        }
        CanonicalComponentCodecValue::Nbt(value) => Some(hash_nbt(value, false)),
        CanonicalComponentCodecValue::Owner(kind, value) => {
            hash_component_owner_value(lookup, *kind, value, depth)
        }
    }
}

fn hash_component_owner_value(
    lookup: &dyn ItemHashLookup,
    kind: CanonicalComponentOwnerValue,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    match kind {
        CanonicalComponentOwnerValue::PlayerProfile => {
            let patch =
                crate::read_item_component(VANILLA_DATA_COMPONENT_PROFILE_TYPE_ID, value, lookup)
                    .ok()?;
            hash_resolvable_profile(patch.profile.as_ref()?)
        }
        CanonicalComponentOwnerValue::Dialog => match value {
            NbtSummaryValue::String(dialog_raw) => {
                let dialog_id = normalize_java_identifier(dialog_raw)?;
                if !lookup.contains_dialog(&dialog_id) {
                    return None;
                }
                Some(hash_string(&dialog_id))
            }
            // `RegistryFileCodec.encode` (`RegistryFileCodec.java:33-46`) encodes direct
            // holders through `Dialog.DIRECT_CODEC`.
            NbtSummaryValue::Compound(_) => hash_inline_dialog(lookup, value, depth + 1),
            _ => None,
        },
        CanonicalComponentOwnerValue::ItemComponentPatch => {
            let patch_hash = hash_hover_item_component_patch(lookup, value, depth)?;
            Some(patch_hash.unwrap_or_else(hash_empty_map))
        }
    }
}

/// Validates and hashes an inline `Dialog` through `Dialog.DIRECT_CODEC` (`Dialog.java:21-22`).
fn hash_inline_dialog(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    let mut context = RegistryCodecDecodeContext::new(
        "minecraft:dialog",
        "Dialog.DIRECT_CODEC",
        RegistryElementSource::NetworkNbt,
    )
    .with_content_registry(lookup.content_registry());
    let decoded =
        decode_dialog_source(RegistryElementValueRef::Nbt(value), "dialog", &mut context).ok()?;
    hash_canonical_dialog(lookup, decoded.network_nbt_unchecked(), depth)
}

fn hash_canonical_dialog(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    let NbtSummaryValue::Compound(entries) = value else {
        return None;
    };
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry.name.try_to_string().ok()?;
        let hashed = match name.as_str() {
            "type" | "after_action" => hash_canonical_java_string(&entry.value)?,
            "title" | "external_title" => hash_component_at_depth(lookup, &entry.value, depth + 1)?,
            "can_close_with_escape" | "pause" => hash_canonical_bool(&entry.value)?,
            "columns" | "button_width" => hash_canonical_int(&entry.value)?,
            "action" | "yes" | "no" | "exit_action" => {
                hash_canonical_action_button(lookup, &entry.value, depth + 1)?
            }
            "actions" => {
                let NbtSummaryValue::List(items) = &entry.value else {
                    return None;
                };
                let mut hashes = Vec::with_capacity(items.len());
                for item in items {
                    hashes.push(hash_canonical_action_button(lookup, item, depth + 1)?);
                }
                hash_list(hashes)
            }
            "body" => match &entry.value {
                NbtSummaryValue::Compound(_) => {
                    hash_canonical_dialog_body(lookup, &entry.value, depth + 1)?
                }
                NbtSummaryValue::List(items) => {
                    let mut hashes = Vec::with_capacity(items.len());
                    for item in items {
                        hashes.push(hash_canonical_dialog_body(lookup, item, depth + 1)?);
                    }
                    hash_list(hashes)
                }
                _ => return None,
            },
            "inputs" => {
                let NbtSummaryValue::List(items) = &entry.value else {
                    return None;
                };
                let mut hashes = Vec::with_capacity(items.len());
                for item in items {
                    hashes.push(hash_canonical_dialog_input(lookup, item, depth + 1)?);
                }
                hash_list(hashes)
            }
            "dialogs" => hash_canonical_dialog_holder_set(lookup, &entry.value, depth + 1)?,
            _ => return None,
        };
        pairs.push((hash_string(&name), hashed));
    }
    Some(hash_map(pairs))
}

fn hash_canonical_dialog_holder_set(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    match value {
        NbtSummaryValue::String(raw) => {
            if let Some(tag_units) = raw.units().strip_prefix(&[u16::from(b'#')]) {
                let tag_id = String::from_utf16(tag_units).ok()?;
                if !matches!(
                    lookup.tag_members("minecraft:dialog", &tag_id),
                    PersistentRegistryTagMembers::Present(_)
                ) {
                    return None;
                }
                return Some(hash_java_string(raw));
            }
            hash_canonical_dialog_holder(lookup, value, depth)
        }
        NbtSummaryValue::Compound(_) => hash_canonical_dialog(lookup, value, depth + 1),
        NbtSummaryValue::List(items) => {
            let mut hashes = Vec::with_capacity(items.len());
            for item in items {
                hashes.push(hash_canonical_dialog_holder(lookup, item, depth + 1)?);
            }
            Some(hash_list(hashes))
        }
        _ => None,
    }
}

fn hash_canonical_dialog_holder(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    match value {
        NbtSummaryValue::String(raw) => {
            let dialog_id = normalize_java_identifier(raw)?;
            if !lookup.contains_dialog(&dialog_id) {
                return None;
            }
            Some(hash_string(&dialog_id))
        }
        NbtSummaryValue::Compound(_) => hash_canonical_dialog(lookup, value, depth + 1),
        _ => None,
    }
}

fn hash_canonical_action_button(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    let NbtSummaryValue::Compound(entries) = value else {
        return None;
    };
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry.name.try_to_string().ok()?;
        let hashed = match name.as_str() {
            "label" | "tooltip" => hash_component_at_depth(lookup, &entry.value, depth + 1)?,
            "width" => hash_canonical_int(&entry.value)?,
            "action" => hash_canonical_dialog_action(lookup, &entry.value, depth + 1)?,
            _ => return None,
        };
        pairs.push((hash_string(&name), hashed));
    }
    Some(hash_map(pairs))
}

fn hash_canonical_dialog_action(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    let NbtSummaryValue::Compound(entries) = value else {
        return None;
    };
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry.name.try_to_string().ok()?;
        let hashed = match name.as_str() {
            "type" | "url" | "command" | "value" | "id" | "template" => {
                hash_canonical_java_string(&entry.value)?
            }
            "page" => hash_canonical_int(&entry.value)?,
            "dialog" => hash_canonical_dialog_holder(lookup, &entry.value, depth + 1)?,
            "payload" | "additions" => hash_nbt(&entry.value, false),
            _ => return None,
        };
        pairs.push((hash_string(&name), hashed));
    }
    Some(hash_map(pairs))
}

fn hash_canonical_dialog_body(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    let NbtSummaryValue::Compound(entries) = value else {
        return None;
    };
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry.name.try_to_string().ok()?;
        let hashed = match name.as_str() {
            "type" => hash_canonical_java_string(&entry.value)?,
            "contents" => hash_component_at_depth(lookup, &entry.value, depth + 1)?,
            "item" => hash_canonical_item_stack_template(lookup, &entry.value, depth + 1)?,
            "description" => hash_canonical_plain_message(lookup, &entry.value, depth + 1)?,
            "show_decorations" | "show_tooltip" => hash_canonical_bool(&entry.value)?,
            "width" | "height" => hash_canonical_int(&entry.value)?,
            _ => return None,
        };
        pairs.push((hash_string(&name), hashed));
    }
    Some(hash_map(pairs))
}

fn hash_canonical_plain_message(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    let NbtSummaryValue::Compound(entries) = value else {
        return None;
    };
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry.name.try_to_string().ok()?;
        let hashed = match name.as_str() {
            "contents" => hash_component_at_depth(lookup, &entry.value, depth + 1)?,
            "width" => hash_canonical_int(&entry.value)?,
            _ => return None,
        };
        pairs.push((hash_string(&name), hashed));
    }
    Some(hash_map(pairs))
}

fn hash_canonical_item_stack_template(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    let NbtSummaryValue::Compound(entries) = value else {
        return None;
    };
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry.name.try_to_string().ok()?;
        match name.as_str() {
            "id" => pairs.push((hash_string(&name), hash_canonical_java_string(&entry.value)?)),
            "count" => pairs.push((hash_string(&name), hash_canonical_int(&entry.value)?)),
            "components" => {
                if let Some(patch_hash) =
                    hash_hover_item_component_patch(lookup, &entry.value, depth + 1)?
                {
                    pairs.push((hash_string(&name), patch_hash));
                }
            }
            _ => return None,
        }
    }
    Some(hash_map(pairs))
}

fn hash_canonical_dialog_input(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    let NbtSummaryValue::Compound(entries) = value else {
        return None;
    };
    let input_type = entries
        .iter()
        .find(|entry| entry.name == "type")
        .and_then(|entry| match &entry.value {
            NbtSummaryValue::String(s) => s.try_to_string().ok(),
            _ => None,
        })?;
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry.name.try_to_string().ok()?;
        let hashed = match name.as_str() {
            "key" | "type" | "on_true" | "on_false" | "label_format" => {
                hash_canonical_java_string(&entry.value)?
            }
            "label" => hash_component_at_depth(lookup, &entry.value, depth + 1)?,
            "width" | "max_length" => hash_canonical_int(&entry.value)?,
            "label_visible" => hash_canonical_bool(&entry.value)?,
            "start" | "end" | "step" => hash_canonical_float(&entry.value)?,
            "initial" => match input_type.as_str() {
                "minecraft:boolean" => hash_canonical_bool(&entry.value)?,
                "minecraft:number_range" => hash_canonical_float(&entry.value)?,
                "minecraft:text" => hash_canonical_java_string(&entry.value)?,
                _ => return None,
            },
            "options" => {
                let NbtSummaryValue::List(items) = &entry.value else {
                    return None;
                };
                let mut hashes = Vec::with_capacity(items.len());
                for item in items {
                    hashes.push(hash_canonical_single_option_entry(
                        lookup,
                        item,
                        depth + 1,
                    )?);
                }
                hash_list(hashes)
            }
            "multiline" => {
                let NbtSummaryValue::Compound(fields) = &entry.value else {
                    return None;
                };
                let mut sub_pairs = Vec::with_capacity(fields.len());
                for field in fields {
                    let field_name = field.name.try_to_string().ok()?;
                    match field_name.as_str() {
                        "max_lines" | "height" => {
                            sub_pairs.push((
                                hash_string(&field_name),
                                hash_canonical_int(&field.value)?,
                            ));
                        }
                        _ => return None,
                    }
                }
                hash_map(sub_pairs)
            }
            _ => return None,
        };
        pairs.push((hash_string(&name), hashed));
    }
    Some(hash_map(pairs))
}

fn hash_canonical_single_option_entry(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<u32> {
    if depth >= MAX_COMPONENT_HASH_DEPTH {
        return None;
    }
    let NbtSummaryValue::Compound(entries) = value else {
        return None;
    };
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in entries {
        let name = entry.name.try_to_string().ok()?;
        let hashed = match name.as_str() {
            "id" => hash_canonical_java_string(&entry.value)?,
            "display" => hash_component_at_depth(lookup, &entry.value, depth + 1)?,
            "initial" => hash_canonical_bool(&entry.value)?,
            _ => return None,
        };
        pairs.push((hash_string(&name), hashed));
    }
    Some(hash_map(pairs))
}

fn hash_canonical_java_string(value: &NbtSummaryValue) -> Option<u32> {
    let NbtSummaryValue::String(text) = value else {
        return None;
    };
    Some(hash_java_string(text))
}

fn hash_canonical_bool(value: &NbtSummaryValue) -> Option<u32> {
    let NbtSummaryValue::Byte(flag) = value else {
        return None;
    };
    Some(hash_boolean(*flag != 0))
}

fn hash_canonical_int(value: &NbtSummaryValue) -> Option<u32> {
    let NbtSummaryValue::Int(number) = value else {
        return None;
    };
    Some(hash_int(*number))
}

fn hash_canonical_float(value: &NbtSummaryValue) -> Option<u32> {
    let NbtSummaryValue::Float(bits) = value else {
        return None;
    };
    Some(hash_float(*bits))
}

/// Hashes a `HoverEvent.ShowItem`'s `components` patch (`ItemStackTemplate.MAP_CODEC`,
/// `HoverEvent.java:127`), returning `Ok(None)` (`Some(None)`) when the patch is empty so
/// `optionalFieldOf("components", DataComponentPatch.EMPTY)` omits the field.
fn hash_hover_item_component_patch(
    lookup: &dyn ItemHashLookup,
    value: &NbtSummaryValue,
    depth: usize,
) -> Option<Option<u32>> {
    let patch =
        crate::read_component_patch_with_content_registry(value, lookup, lookup.content_registry())
            .ok()?;
    if patch.added_type_ids.is_empty() && patch.removed_type_ids.is_empty() {
        return Some(None);
    }
    let mut component_pairs =
        Vec::with_capacity(patch.added_type_ids.len() + patch.removed_type_ids.len());
    // `DataComponentPatch.CODEC` (`DataComponentPatch.java:46`) skips transient entries.
    for &type_id in &patch.added_type_ids {
        let comp = vanilla_data_component_type(type_id)?;
        if !comp.persistent {
            continue;
        }
        let value_hash = hash_component_value_at_depth(lookup, &patch, type_id, depth + 1)?;
        component_pairs.push((hash_string(comp.resource_id), value_hash));
    }
    for &type_id in &patch.removed_type_ids {
        let comp = vanilla_data_component_type(type_id)?;
        if !comp.persistent {
            continue;
        }
        component_pairs.push((
            hash_string(&format!("!{}", comp.resource_id)),
            hash_empty_map(),
        ));
    }
    Some(Some(hash_map(component_pairs)))
}

/// `ResolvableProfile.CODEC` (`ResolvableProfile.java:28-35`).
pub fn hash_resolvable_profile(profile: &ResolvableProfileSummary) -> Option<u32> {
    let mut pairs = Vec::new();
    match profile.kind {
        ResolvableProfileKindSummary::GameProfile => {
            let uuid = profile.uuid?;
            let bits = uuid.as_u128();
            pairs.push((
                hash_string("id"),
                hash_int_array([
                    (bits >> 96) as i32,
                    (bits >> 64) as i32,
                    (bits >> 32) as i32,
                    bits as i32,
                ]),
            ));
            let name = profile.name.as_deref()?;
            if !valid_player_name(name) {
                return None;
            }
            pairs.push((hash_string("name"), hash_string(name)));
        }
        ResolvableProfileKindSummary::Partial => {
            if let Some(uuid) = profile.uuid {
                let bits = uuid.as_u128();
                pairs.push((
                    hash_string("id"),
                    hash_int_array([
                        (bits >> 96) as i32,
                        (bits >> 64) as i32,
                        (bits >> 32) as i32,
                        bits as i32,
                    ]),
                ));
            }
            if let Some(name) = &profile.name {
                if !valid_player_name(name) {
                    return None;
                }
                pairs.push((hash_string("name"), hash_string(name)));
            }
        }
    }
    if !profile.properties.is_empty() {
        let mut prop_hashes = Vec::with_capacity(profile.properties.len());
        for prop in &profile.properties {
            let mut prop_fields = vec![
                ("name", hash_java_string(&prop.name)),
                ("value", hash_java_string(&prop.value)),
            ];
            if let Some(sig) = &prop.signature {
                prop_fields.push(("signature", hash_java_string(sig)));
            }
            prop_hashes.push(hash_record(prop_fields));
        }
        pairs.push((hash_string("properties"), hash_list(prop_hashes)));
    }
    if let Some(body) = &profile.skin_patch.body {
        pairs.push((
            hash_string("texture"),
            hash_string(&normalize_codec_identifier(&body.asset_id)?),
        ));
    }
    if let Some(cape) = &profile.skin_patch.cape {
        pairs.push((
            hash_string("cape"),
            hash_string(&normalize_codec_identifier(&cape.asset_id)?),
        ));
    }
    if let Some(elytra) = &profile.skin_patch.elytra {
        pairs.push((
            hash_string("elytra"),
            hash_string(&normalize_codec_identifier(&elytra.asset_id)?),
        ));
    }
    if let Some(model) = profile.skin_patch.model {
        let model_name = match model {
            PlayerModelTypeSummary::Slim => "slim",
            PlayerModelTypeSummary::Wide => "wide",
        };
        pairs.push((hash_string("model"), hash_string(model_name)));
    }
    Some(hash_map(pairs))
}

use bbb_protocol::nbt_summary::compound_field as field;
use bbb_protocol::{decode_nbt_summary, NbtSummaryEntry, NbtSummaryValue};

use crate::{Result, WorldDecodeError};

use super::{
    state::{SpawnerBlockEntityData, TrialSpawnerEntityNbtProjection},
    trial_spawner::decode_entity_projection,
};

const DEFAULT_SPAWN_DELAY: i32 = 20;
const DEFAULT_MIN_SPAWN_DELAY: i32 = 200;
const DEFAULT_REQUIRED_PLAYER_RANGE: i32 = 16;

pub(crate) fn decode_spawner_block_entity_data(
    raw_nbt: &[u8],
) -> Result<Option<SpawnerBlockEntityData>> {
    let Some(root) = decode_nbt_summary(raw_nbt).map_err(WorldDecodeError::Protocol)? else {
        return Ok(None);
    };
    let NbtSummaryValue::Compound(entries) = root else {
        return Ok(None);
    };

    let spawn_entity = spawner_entity_projection(&entries);
    let entity_id = spawn_entity
        .as_ref()
        .and_then(|entity| entity.entity_id.clone());
    let spawn_delay = nbt_i32(field(&entries, "Delay")).unwrap_or(DEFAULT_SPAWN_DELAY);
    let min_spawn_delay =
        nbt_i32(field(&entries, "MinSpawnDelay")).unwrap_or(DEFAULT_MIN_SPAWN_DELAY);
    let required_player_range =
        nbt_i32(field(&entries, "RequiredPlayerRange")).unwrap_or(DEFAULT_REQUIRED_PLAYER_RANGE);

    if entity_id.is_none()
        && field(&entries, "Delay").is_none()
        && field(&entries, "MinSpawnDelay").is_none()
        && field(&entries, "RequiredPlayerRange").is_none()
    {
        return Ok(None);
    }

    Ok(Some(SpawnerBlockEntityData {
        entity_id,
        spawn_entity,
        spawn_delay,
        min_spawn_delay,
        required_player_range,
    }))
}

fn spawner_entity_projection(
    entries: &[NbtSummaryEntry],
) -> Option<TrialSpawnerEntityNbtProjection> {
    let NbtSummaryValue::Compound(spawn_data) = field(entries, "SpawnData")? else {
        return None;
    };
    let nested = match field(spawn_data, "entity") {
        Some(NbtSummaryValue::Compound(entity)) => entity,
        _ => spawn_data,
    };
    let projection = decode_entity_projection(nested);
    projection.entity_id.as_ref()?;
    Some(projection)
}

fn nbt_i32(value: Option<&NbtSummaryValue>) -> Option<i32> {
    match value? {
        NbtSummaryValue::Short(value) => Some(i32::from(*value)),
        NbtSummaryValue::Int(value) => Some(*value),
        _ => None,
    }
}

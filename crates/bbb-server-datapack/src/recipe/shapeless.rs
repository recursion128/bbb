//! `ShapelessRecipe` (`ShapelessRecipe.java:60-67`).

use super::ingredient::{Ingredient, ItemStackTemplate, ItemTagIndex};
use super::input::CraftingInput;
use super::RecipeDecodeError;
use bbb_registry_codec::{
    registry_codec::RegistryReferenceLookup, PersistentItemStackHolderResolver,
    RegistryElementValueRef,
};

fn decode_error(message: impl Into<String>) -> RecipeDecodeError {
    RecipeDecodeError {
        message: message.into(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShapelessRecipe {
    pub ingredients: Vec<Ingredient>,
    pub result: ItemStackTemplate,
}

impl ShapelessRecipe {
    pub(super) fn parse_source(
        root: RegistryElementValueRef<'_>,
        lookup: &(impl RegistryReferenceLookup + PersistentItemStackHolderResolver),
    ) -> Result<Self, RecipeDecodeError> {
        use super::source::{list, required, template};
        let raw = list(required(root, "ingredients")?, "ingredients")?;
        if raw.len() == 0 || raw.len() > 9 {
            return Err(decode_error("shapeless ingredients must be 1..=9"));
        }
        let content_registry = lookup.content_registry();
        Ok(Self {
            ingredients: raw
                .map(|value| {
                    Ingredient::parse_source_with_content_registry(value, content_registry)
                })
                .collect::<Result<_, _>>()?,
            result: template(required(root, "result")?, lookup)?,
        })
    }

    /// `ShapelessRecipe.matches` (`ShapelessRecipe.java:60-67`).
    pub fn matches(&self, input: &CraftingInput, tags: &ItemTagIndex) -> bool {
        if input.ingredient_count() != i32::try_from(self.ingredients.len()).unwrap_or(0) {
            return false;
        }
        if input.size() == 1 && self.ingredients.len() == 1 {
            return self.ingredients[0].test(input.get_item(0), tags);
        }
        can_craft(&self.ingredients, &input.occupied(), tags)
    }
}

/// Compact bipartite matching for `StackedItemContents.canCraft` (≤9 slots).
///
/// Precomputes one bitmask of compatible slots per ingredient and runs Kuhn's
/// augmenting-path algorithm (`O(n^2)` bit steps, zero heap allocations) so
/// worst-case near-matches never backtrack over `9!` permutations.
fn can_craft(
    ingredients: &[Ingredient],
    stacks: &[&bbb_protocol::packets::ItemStackSummary],
    tags: &ItemTagIndex,
) -> bool {
    const MAX_STACK_SLOTS: usize = 16;
    const UNMATCHED: u8 = u8::MAX;

    let count = ingredients.len();
    if count != stacks.len() {
        return false;
    }
    if count == 0 {
        return true;
    }
    debug_assert!(count <= MAX_STACK_SLOTS);
    if count > MAX_STACK_SLOTS {
        return can_craft_large(ingredients, stacks, tags);
    }

    let mut masks = [0u16; MAX_STACK_SLOTS];
    let mut union_mask = 0u16;
    for (index, ingredient) in ingredients.iter().enumerate() {
        let mut mask = 0u16;
        for (slot, stack) in stacks.iter().enumerate() {
            if ingredient.test(stack, tags) {
                mask |= 1u16 << slot;
            }
        }
        if mask == 0 {
            return false;
        }
        masks[index] = mask;
        union_mask |= mask;
    }
    if (union_mask.count_ones() as usize) < count {
        return false;
    }

    let mut match_slot = [UNMATCHED; MAX_STACK_SLOTS];
    for ingredient_index in 0..count {
        let mut visited_slots = 0u16;
        if !augment_small(
            ingredient_index,
            &masks[..count],
            &mut match_slot[..count],
            &mut visited_slots,
        ) {
            return false;
        }
    }
    true
}

fn augment_small(
    ingredient_index: usize,
    masks: &[u16],
    match_slot: &mut [u8],
    visited_slots: &mut u16,
) -> bool {
    let mut remaining = masks[ingredient_index] & !*visited_slots;
    while remaining != 0 {
        let slot = remaining.trailing_zeros() as usize;
        let bit = 1u16 << slot;
        remaining &= !bit;
        *visited_slots |= bit;
        let current = match_slot[slot];
        if current == u8::MAX
            || augment_small(usize::from(current), masks, match_slot, visited_slots)
        {
            match_slot[slot] = ingredient_index as u8;
            return true;
        }
    }
    false
}

fn can_craft_large(
    ingredients: &[Ingredient],
    stacks: &[&bbb_protocol::packets::ItemStackSummary],
    tags: &ItemTagIndex,
) -> bool {
    let count = ingredients.len();
    let edges: Vec<Vec<usize>> = ingredients
        .iter()
        .map(|ingredient| {
            stacks
                .iter()
                .enumerate()
                .filter_map(|(slot, stack)| ingredient.test(stack, tags).then_some(slot))
                .collect()
        })
        .collect();
    if edges.iter().any(Vec::is_empty) {
        return false;
    }
    let mut match_slot = vec![None; count];
    for ingredient_index in 0..count {
        let mut visited = vec![false; count];
        if !augment_large(ingredient_index, &edges, &mut match_slot, &mut visited) {
            return false;
        }
    }
    true
}

fn augment_large(
    ingredient_index: usize,
    edges: &[Vec<usize>],
    match_slot: &mut [Option<usize>],
    visited: &mut [bool],
) -> bool {
    for &slot in &edges[ingredient_index] {
        if visited[slot] {
            continue;
        }
        visited[slot] = true;
        if match_slot[slot].is_none_or(|prev| augment_large(prev, edges, match_slot, visited)) {
            match_slot[slot] = Some(ingredient_index);
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipe::ingredient::IngredientTerm;
    use bbb_protocol::item_types::{
        VANILLA_ITEM_DIAMOND_ID, VANILLA_ITEM_GOLD_INGOT_ID, VANILLA_ITEM_IRON_INGOT_ID,
        VANILLA_ITEM_STICK_ID,
    };
    use bbb_protocol::packets::ItemStackSummary;

    fn stack(item_id: i32) -> ItemStackSummary {
        ItemStackSummary {
            item_id: Some(item_id),
            count: 1,
            component_patch: Default::default(),
        }
    }

    fn ingredient(items: &[i32]) -> Ingredient {
        Ingredient {
            terms: items.iter().copied().map(IngredientTerm::Item).collect(),
        }
    }

    #[test]
    fn shapeless_matching_handles_augmenting_reassignment_and_worst_case_9_slot_miss() {
        let tags = ItemTagIndex::default();
        let iron = stack(VANILLA_ITEM_IRON_INGOT_ID);
        let gold = stack(VANILLA_ITEM_GOLD_INGOT_ID);
        let stick = stack(VANILLA_ITEM_STICK_ID);
        let diamond = stack(VANILLA_ITEM_DIAMOND_ID);

        // Ingredient 0 matches iron or gold, ingredient 1 matches only iron:
        // augmenting path reassigns ingredient 0 -> gold so ingredient 1 takes iron.
        let ingredients = vec![
            ingredient(&[VANILLA_ITEM_IRON_INGOT_ID, VANILLA_ITEM_GOLD_INGOT_ID]),
            ingredient(&[VANILLA_ITEM_IRON_INGOT_ID]),
        ];
        assert!(can_craft(&ingredients, &[&iron, &gold], &tags));
        assert!(!can_craft(&ingredients, &[&gold, &gold], &tags));

        // Worst-case 9-slot non-match: all 9 ingredients accept iron or diamond,
        // 8 slots are iron and the 9th is stick -> fails without 9! backtracking.
        let nine_iron_or_diamond =
            vec![ingredient(&[VANILLA_ITEM_IRON_INGOT_ID, VANILLA_ITEM_DIAMOND_ID]); 9];
        let eight_iron_one_stick = [
            &iron, &iron, &iron, &iron, &iron, &iron, &iron, &iron, &stick,
        ];
        assert!(!can_craft(
            &nine_iron_or_diamond,
            &eight_iron_one_stick,
            &tags
        ));

        // Replacing stick with diamond makes all 9 match.
        let eight_iron_one_diamond = [
            &iron, &iron, &iron, &iron, &iron, &iron, &iron, &iron, &diamond,
        ];
        assert!(can_craft(
            &nine_iron_or_diamond,
            &eight_iron_one_diamond,
            &tags
        ));
    }
}

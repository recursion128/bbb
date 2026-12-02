//! Thin `RegistryJsonValue` adapter over the single `bbb_protocol::nbt_summary`
//! `JsonOps.convertTo(NbtOps)` owner.

use std::borrow::Cow;

use bbb_protocol::codec::Result as ProtocolResult;
use bbb_protocol::nbt_summary::{
    json_input_to_nbt_with_limits, JsonToNbtInput, JsonToNbtLimits, JsonToNbtNode, JsonToNbtNumber,
};
use bbb_protocol::{JavaString, NbtSummaryValue};

use crate::registry_codec::{RegistryElementValueRef, RegistryJsonValue};

impl JsonToNbtInput for RegistryJsonValue {
    fn json_nbt_node(&self) -> JsonToNbtNode<'_> {
        match self {
            RegistryJsonValue::Null => JsonToNbtNode::Null,
            RegistryJsonValue::Bool(value) => JsonToNbtNode::Bool(*value),
            RegistryJsonValue::Number(lexeme) => {
                JsonToNbtNode::Number(JsonToNbtNumber::Lexeme(lexeme))
            }
            RegistryJsonValue::String(value) => JsonToNbtNode::JavaString(value),
            RegistryJsonValue::Array(values) => JsonToNbtNode::Array(values.len()),
            RegistryJsonValue::Object(entries) => JsonToNbtNode::Object(entries.len()),
        }
    }

    fn visit_json_nbt_array(
        &self,
        mut visit: impl FnMut(&Self) -> ProtocolResult<()>,
    ) -> ProtocolResult<()> {
        if let RegistryJsonValue::Array(values) = self {
            for value in values {
                visit(value)?;
            }
        }
        Ok(())
    }

    fn visit_json_nbt_object(
        &self,
        mut visit: impl FnMut(Cow<'_, JavaString>, &Self) -> ProtocolResult<()>,
    ) -> ProtocolResult<()> {
        if let RegistryJsonValue::Object(entries) = self {
            for (name, value) in entries {
                visit(Cow::Borrowed(name), value)?;
            }
        }
        Ok(())
    }
}

/// The NBT view of a registry codec input: NBT is borrowed, JSON is converted.
pub(crate) fn element_value_to_nbt(
    input: RegistryElementValueRef<'_>,
) -> Result<Cow<'_, NbtSummaryValue>, String> {
    Ok(match input {
        RegistryElementValueRef::Nbt(value) => Cow::Borrowed(value),
        RegistryElementValueRef::Json(value) => Cow::Owned(json_to_nbt(value)?),
        RegistryElementValueRef::NbtByte(value) => Cow::Owned(NbtSummaryValue::Byte(value)),
        RegistryElementValueRef::NbtInt(value) => Cow::Owned(NbtSummaryValue::Int(value)),
        RegistryElementValueRef::NbtLong(value) => Cow::Owned(NbtSummaryValue::Long(value)),
    })
}

/// Converts one datapack JSON value through the shared `JsonOps -> NbtOps` owner
/// with [`JsonToNbtLimits::DATAPACK_JSON`].
pub fn json_to_nbt(value: &RegistryJsonValue) -> Result<NbtSummaryValue, String> {
    json_input_to_nbt_with_limits(value, JsonToNbtLimits::DATAPACK_JSON)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bbb_protocol::NbtSummaryEntry;

    #[test]
    fn json_converts_through_nbt_ops_shapes() {
        let json = RegistryJsonValue::Object(vec![
            (
                "id".into(),
                RegistryJsonValue::String("minecraft:stone".into()),
            ),
            ("count".into(), RegistryJsonValue::Number("3".into())),
            ("flag".into(), RegistryJsonValue::Bool(true)),
            ("gone".into(), RegistryJsonValue::Null),
            ("removed".into(), RegistryJsonValue::Number("7".into())),
            ("removed".into(), RegistryJsonValue::Null),
            ("count".into(), RegistryJsonValue::Number("4".into())),
            (
                "list".into(),
                RegistryJsonValue::Array(vec![RegistryJsonValue::Number("1.5".into())]),
            ),
        ]);
        let entry = |name: &str, value| NbtSummaryEntry {
            name: name.into(),
            value,
        };
        assert_eq!(
            json_to_nbt(&json).unwrap(),
            NbtSummaryValue::Compound(vec![
                entry("id", NbtSummaryValue::String("minecraft:stone".into())),
                entry("count", NbtSummaryValue::Byte(4)),
                entry("flag", NbtSummaryValue::Byte(1)),
                entry(
                    "list",
                    NbtSummaryValue::List(vec![NbtSummaryValue::Float(1.5f32.to_bits())])
                ),
            ])
        );
        assert!(json_to_nbt(&RegistryJsonValue::Null).is_err());
    }

    #[test]
    fn serde_json_and_registry_json_bridges_produce_identical_nbt_shapes() {
        let serde_input = serde_json::json!({
            "byte": 1,
            "short": 300,
            "int": 70_000,
            "long": 4_294_967_296_u64,
            "float": 1.5,
            "double": 1.1,
            "flag": true,
            "omitted": null,
            "nested": [1, 2.5]
        });
        let registry_input = crate::parse_registry_json(&serde_json::to_vec(&serde_input).unwrap())
            .expect("valid JSON");
        assert_eq!(
            bbb_protocol::json_value_to_nbt_summary(&serde_input).unwrap(),
            json_to_nbt(&registry_input).unwrap()
        );

        // Both bridges keep fractional floats that round to `f64(1.0)` as `Float(1.0)` rather than `Byte(1)`.
        let rounded_raw = br#"{"x":0.99999999999999999}"#;
        let serde_rounded: serde_json::Value = serde_json::from_slice(rounded_raw).unwrap();
        let registry_rounded = crate::parse_registry_json(rounded_raw).unwrap();
        let expected_rounded = NbtSummaryValue::Compound(vec![NbtSummaryEntry {
            name: "x".into(),
            value: NbtSummaryValue::Float(1.0_f32.to_bits()),
        }]);
        assert_eq!(
            bbb_protocol::json_value_to_nbt_summary(&serde_rounded).unwrap(),
            expected_rounded
        );
        assert_eq!(json_to_nbt(&registry_rounded).unwrap(), expected_rounded);

        // Both bridges canonicalize `-0.0` float tags to `+0.0` (`FloatTag.valueOf`).
        let underflow_neg_zero_raw = br#"{"z":-1e-500}"#;
        let serde_underflow: serde_json::Value =
            serde_json::from_slice(underflow_neg_zero_raw).unwrap();
        let registry_underflow = crate::parse_registry_json(underflow_neg_zero_raw).unwrap();
        let expected_pos_zero = NbtSummaryValue::Compound(vec![NbtSummaryEntry {
            name: "z".into(),
            value: NbtSummaryValue::Float(0.0_f32.to_bits()),
        }]);
        assert_eq!(
            bbb_protocol::json_value_to_nbt_summary(&serde_underflow).unwrap(),
            expected_pos_zero
        );
        assert_eq!(json_to_nbt(&registry_underflow).unwrap(), expected_pos_zero);
        let serde_neg_zero: serde_json::Value = serde_json::from_str("-0.0").unwrap();
        assert_eq!(
            bbb_protocol::json_value_to_nbt_summary(&serde_neg_zero).unwrap(),
            NbtSummaryValue::Float(0.0_f32.to_bits())
        );

        // Both bridges reject `null` elements inside arrays instead of dropping and shifting indices.
        let array_with_null_raw = br#"[1, null, 2]"#;
        let serde_array: serde_json::Value = serde_json::from_slice(array_with_null_raw).unwrap();
        let registry_array = crate::parse_registry_json(array_with_null_raw).unwrap();
        assert!(bbb_protocol::json_value_to_nbt_summary(&serde_array).is_err());
        assert!(json_to_nbt(&registry_array).is_err());
    }
}

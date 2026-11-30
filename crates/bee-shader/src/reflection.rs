use crate::{EntryPoint, ShaderError, ShaderStage};
use bee_rhi::{BindlessKind, BindlessLimits, ShaderBinding, PUSH_CONSTANT_BYTES};
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShaderReflection {
    pub entry: String,
    pub stage: ShaderStage,
    pub push_constant_size: u32,
    pub bindings: Vec<ShaderBinding>,
}

#[derive(Deserialize)]
struct Document {
    parameters: Vec<Parameter>,
    #[serde(rename = "entryPoints")]
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    stage: Option<String>,
    #[serde(default)]
    scope: Scope,
}

#[derive(Default, Deserialize)]
struct Scope {
    #[serde(default)]
    parameters: Vec<Parameter>,
}

#[derive(Deserialize)]
struct Parameter {
    name: String,
    #[serde(rename = "type")]
    ty: Value,
    binding: Option<Binding>,
    #[serde(default)]
    bindings: Vec<Binding>,
}

#[derive(Deserialize)]
struct Binding {
    kind: String,
    index: Option<u32>,
    #[serde(default)]
    space: u32,
}

pub(crate) fn stage_name(stage: ShaderStage) -> &'static str {
    match stage {
        ShaderStage::Vertex => "vertex",
        ShaderStage::Fragment => "fragment",
        ShaderStage::Compute => "compute",
        ShaderStage::RayGeneration => "raygeneration",
        ShaderStage::Miss => "miss",
        ShaderStage::ClosestHit => "closesthit",
        ShaderStage::AnyHit => "anyhit",
        ShaderStage::Intersection => "intersection",
        ShaderStage::Callable => "callable",
    }
}

impl ShaderReflection {
    pub fn from_slang_json(json: &[u8], entry: EntryPoint<'_>) -> Result<Self, ShaderError> {
        let doc: Document = serde_json::from_slice(json)
            .map_err(|error| ShaderError::Reflection(error.to_string()))?;
        let reflected_entry = doc
            .entries
            .iter()
            .find(|point| {
                point.name == entry.name
                    && match &point.stage {
                        Some(stage) => stage.eq_ignore_ascii_case(stage_name(entry.stage)),
                        // slangc 不一定为光追入口输出阶段，编译请求已显式指定该值。
                        None => !matches!(
                            entry.stage,
                            ShaderStage::Vertex | ShaderStage::Fragment | ShaderStage::Compute
                        ),
                    }
            })
            .ok_or_else(|| ShaderError::Reflection(format!("missing entry {}", entry.name)))?;

        let mut push_constant_size = None;
        let mut bindings = Vec::new();
        for param in doc
            .parameters
            .iter()
            .chain(&reflected_entry.scope.parameters)
        {
            let invalid = || {
                ShaderError::Reflection(format!(
                    "unsupported layout for shader parameter {}",
                    param.name
                ))
            };
            for binding in param.binding.iter().chain(&param.bindings) {
                match binding.kind.as_str() {
                    "pushConstantBuffer" if push_constant_size.is_none() => {
                        push_constant_size = Some(
                            u32_field(&param.ty["elementVarLayout"]["binding"]["size"])
                                .ok_or_else(invalid)?,
                        );
                    }
                    "descriptorTableSlot" => {
                        let (kind, count) = descriptor(&param.ty).ok_or_else(invalid)?;
                        bindings.push(ShaderBinding {
                            set: binding.space,
                            slot: binding.index.ok_or_else(invalid)?,
                            kind,
                            count,
                        });
                    }
                    "varyingInput" | "varyingOutput" | "rayPayload" | "hitAttributes"
                    | "callablePayload" => {}
                    _ => return Err(invalid()),
                }
            }
        }

        let reflection = Self {
            entry: entry.name.to_owned(),
            stage: entry.stage,
            push_constant_size: push_constant_size.unwrap_or(0),
            bindings,
        };
        validate_abi(
            reflection.push_constant_size,
            &reflection.bindings,
            BindlessLimits::MAX,
        )?;
        Ok(reflection)
    }
}

pub fn validate_abi(
    push_constant_size: u32,
    bindings: &[ShaderBinding],
    limits: BindlessLimits,
) -> Result<(), ShaderError> {
    if push_constant_size > PUSH_CONSTANT_BYTES {
        return Err(ShaderError::Reflection(format!(
            "push constants use {push_constant_size} bytes but only {PUSH_CONSTANT_BYTES} are available"
        )));
    }

    let mut occupied = 0_u32;
    for &ShaderBinding {
        set,
        slot,
        kind,
        count,
    } in bindings
    {
        if set != 0 || slot != kind as u32 {
            return Err(ShaderError::Reflection(format!(
                "{kind:?} at set {set} binding {slot} must use set 0 binding {}",
                kind as u32
            )));
        }
        let limit = limits.get(kind);
        if limit == 0 || count.is_some_and(|count| count == 0 || count > limit) {
            return Err(ShaderError::Reflection(format!(
                "{kind:?} at binding {slot} requests {count:?} descriptors with a limit of {limit}"
            )));
        }
        if occupied & (1 << slot) != 0 {
            return Err(ShaderError::Reflection(format!(
                "duplicate descriptor binding at set {set} binding {slot}"
            )));
        }
        occupied |= 1 << slot;
    }
    Ok(())
}

fn u32_field(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok()
}

fn descriptor(ty: &Value) -> Option<(BindlessKind, Option<u32>)> {
    let (ty, count) = if ty["kind"].as_str()? == "array" {
        let count = u32_field(&ty["elementCount"])?;
        (&ty["elementType"], (count != 0).then_some(count))
    } else {
        (ty, Some(1))
    };
    let kind = match ty["kind"].as_str()? {
        "samplerState" => BindlessKind::Sampler,
        "resource" => match ty["baseShape"].as_str()? {
            "byteAddressBuffer" | "structuredBuffer" => BindlessKind::Buffer,
            "accelerationStructure" => BindlessKind::AccelerationStructure,
            "texture2D" if ty["combined"].as_bool() != Some(true) => {
                match ty["access"].as_str().unwrap_or("read") {
                    "read" => BindlessKind::SampledTexture,
                    "readWrite" | "write" => BindlessKind::StorageTexture,
                    _ => return None,
                }
            }
            _ => return None,
        },
        _ => return None,
    };
    Some((kind, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_duplicate_bindings_and_device_capacity() {
        let buffer = ShaderBinding {
            set: 0,
            slot: 0,
            kind: BindlessKind::Buffer,
            count: Some(2),
        };
        assert!(validate_abi(128, &[buffer], BindlessLimits::MAX).is_ok());
        assert!(validate_abi(128, &[buffer, buffer], BindlessLimits::MAX)
            .unwrap_err()
            .to_string()
            .contains("duplicate descriptor binding"));
        let tiny_table = BindlessLimits {
            buffers: 1,
            ..BindlessLimits::MAX
        };
        assert!(validate_abi(128, &[buffer], tiny_table).is_err());
        assert!(validate_abi(129, &[], BindlessLimits::MAX).is_err());
    }
}

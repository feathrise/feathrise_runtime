//! 场景只存稳定类型 ID 和字段值。类型说明来自当前连接的工程，不依赖编辑器或游戏代码。

use bevy::prelude::Resource;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const CATALOG_FORMAT: &str = "feathrise-placement-components-v1";
pub type ComponentValues = BTreeMap<String, Value>;

#[derive(Resource, Clone, Default, Debug, Serialize, Deserialize)]
pub struct ComponentCatalog(pub BTreeMap<String, Field>);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Field {
    pub kind: Kind,
    pub default: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Kind {
    Bool,
    Integer { min: i64, max: u64 },
    Float { single: bool },
    Text,
    AssetPath,
    PlacementId,
    Choice(Vec<String>),
    Group(BTreeMap<String, Field>),
    List(Box<Field>),
}

impl Field {
    /// 只补充已注册类型新增的字段。保留暂时未识别的旧字段，避免一次编辑丢掉数据。
    pub fn complete(&self, value: &mut Value) -> Result<(), String> {
        match &self.kind {
            Kind::Group(fields) => {
                let object = value.as_object_mut().ok_or("需要一组字段")?;
                for (name, field) in fields {
                    let item = object.entry(name).or_insert_with(|| field.default.clone());
                    field.complete(item).map_err(|e| format!("{name} · {e}"))?;
                }
                Ok(())
            }
            Kind::List(field) => {
                for (i, item) in value.as_array_mut().ok_or("需要列表")?.iter_mut().enumerate() {
                    field.complete(item).map_err(|e| format!("[{i}] · {e}"))?;
                }
                Ok(())
            }
            kind => kind.validate(value),
        }
    }
}

impl Kind {
    pub fn parse(&self, text: &str) -> Result<Value, String> {
        let value = match self {
            Self::Integer { .. } => text
                .trim()
                .parse::<i64>()
                .map(Value::from)
                .or_else(|_| text.trim().parse::<u64>().map(Value::from))
                .map_err(|_| "请输入整数")?,
            Self::Float { .. } => Value::from(text.trim().parse::<f64>().map_err(|_| "请输入数值")?),
            Self::Text | Self::AssetPath | Self::PlacementId => Value::String(text.into()),
            _ => return Err("请使用对应的字段控件".into()),
        };
        self.validate(&value)?;
        Ok(value)
    }

    fn validate(&self, value: &Value) -> Result<(), String> {
        let valid = match self {
            Self::Bool => value.is_boolean(),
            Self::Integer { min, max } => {
                if !value.as_u64().is_some_and(|x| x <= *max)
                    && !value.as_i64().is_some_and(|x| x < 0 && x >= *min)
                {
                    return Err(format!("需要 {min} 到 {max} 之间的整数"));
                }
                true
            }
            Self::Float { single } => value
                .as_f64()
                .is_some_and(|x| x.is_finite() && (!single || (x as f32).is_finite())),
            Self::Text => value.is_string(),
            Self::AssetPath => {
                let path = value.as_str().ok_or("需要工程资源路径")?;
                if !path.is_empty()
                    && (path.contains(['\\', ':', '\0'])
                        || path.split('/').any(|p| matches!(p, "" | "." | "..")))
                {
                    return Err("请使用资源根下的相对路径，以 / 分隔".into());
                }
                true
            }
            Self::PlacementId => value.as_str().is_some_and(|id| !id.chars().any(char::is_control)),
            Self::Choice(choices) => value.as_str().is_some_and(|s| choices.iter().any(|v| v == s)),
            Self::Group(_) | Self::List(_) => false,
        };
        valid.then_some(()).ok_or_else(|| "字段值与工程类型不匹配".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validate_exact_numbers_paths_and_schema_evolution() {
        let byte = Kind::Integer { min: 0, max: 255 };
        assert!(byte.parse("-1").is_err() && byte.parse("256").is_err());
        assert_eq!(byte.parse("255").unwrap(), json!(255));
        assert!(Kind::Float { single: true }.parse("1e100").is_err());
        assert!(Kind::Float { single: false }.parse("NaN").is_err());
        for bad in ["../a", "/a", "D:/abc", "a/../c", "a\\b"] {
            assert!(Kind::AssetPath.parse(bad).is_err());
        }
        let field = Field {
            kind: Kind::Group(BTreeMap::from([(
                "count".into(),
                Field {
                    kind: byte,
                    default: json!(1),
                },
            )])),
            default: json!({"count": 1}),
        };
        let mut old = json!({"legacy": 10});
        field.complete(&mut old).unwrap();
        assert_eq!(old, json!({"legacy": 10, "count": 1}));
    }
}
